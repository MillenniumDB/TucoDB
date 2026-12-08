use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::catalog::header::*;
use crate::catalog::import::disk_vector::DiskVector;
use crate::catalog::import::external_writer::ExternalWriter;
use crate::catalog::import::lexer::{Lexer, Token};
use crate::catalog::node_name::NodeName;
use crate::catalog::stats::{StatType, TensorKeyMeta};
use crate::catalog::strings::hash64;
use crate::catalog::tensor::{
    TensorDType, hash32_f32, hash32_f64, norm_f32, norm_f64, parse_typed_tensor,
};
use crate::catalog::value::{DateTime, Value, ValueDiskType};
use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::Record;
use crate::storage::bplus_tree::bulk_load::{DictCountStat, NoStat};
use crate::storage::file::resolve_graph_paths;
use crate::storage::page::PAGE_SIZE;
use crate::storage::tensor_store::{encode_alive_meta, tensor_meta_path, tensor_vec_path};

struct BulkTensorWriter {
    vec_writer: BufWriter<File>,
    meta_writer: BufWriter<File>,
    slot_count: u32,
}

impl BulkTensorWriter {
    fn create(graph_dir: &Path, key_id: u32, is_edge: bool) -> Result<Self> {
        let vec_file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(tensor_vec_path(graph_dir, key_id, is_edge))?;
        let meta_file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(tensor_meta_path(graph_dir, key_id, is_edge))?;
        Ok(Self {
            vec_writer: BufWriter::with_capacity(256 * 1024, vec_file),
            meta_writer: BufWriter::with_capacity(64 * 1024, meta_file),
            slot_count: 0,
        })
    }

    fn append(&mut self, entity_id: u64, raw_bytes: &[u8], norm: f64) -> Result<u32> {
        let slot_id = self.slot_count;
        self.slot_count = self.slot_count.checked_add(1).ok_or_else(|| {
            DatabaseError::QueryExecution("Tensor slot count overflow during bulk import".into())
        })?;
        self.vec_writer.write_all(raw_bytes)?;
        self.meta_writer
            .write_all(&encode_alive_meta(entity_id, norm))?;
        Ok(slot_id)
    }

    fn finish(&mut self) -> Result<()> {
        self.vec_writer.flush()?;
        self.meta_writer.flush()?;
        Ok(())
    }
}

/// Configuration options for bulk import.
#[derive(Debug, Clone)]
pub struct ImportConfig {
    /// Directory for temporary sort spillover files. If None, in-memory vectors are used.
    pub temp_dir: Option<PathBuf>,
    /// Memory threshold in tuples before spilling to disk.
    pub mem_limit_tuples: usize,
}

impl Default for ImportConfig {
    fn default() -> Self {
        Self {
            temp_dir: None,
            mem_limit_tuples: 2_000_000,
        }
    }
}

/// Statistics reported upon import completion.
#[derive(Debug, Clone, Default)]
pub struct ImportSummary {
    pub node_count: u64,
    pub edge_count: u64,
    pub node_label_count: u64,
    pub node_key_count: u64,
    pub edge_key_count: u64,
    pub total_pages: u32,
    pub parsing_errors: u64,
    pub error_messages: Vec<String>,
}

/// Orchestrates end-to-end bulk import from Quad Model text streams into graph database files.
pub struct BulkImporter {
    config: ImportConfig,
    ext_bytes2id: HashMap<Vec<u8>, u64>,
    label2id: HashMap<String, u32>,
    key2id: HashMap<String, u32>,
    labels_vec: Vec<String>,
    keys_vec: Vec<String>,
    node_name2id: HashMap<Record<9>, u64>,

    node_count: u64,
    edge_count: u64,
    node_label_count: u64,
    node_key_count: u64,
    edge_key_count: u64,
    parsing_errors: u64,
    error_messages: Vec<String>,

    node_name: DiskVector<15>,
    node_label: DiskVector<10>,
    node_key_value: DiskVector<19>,
    edge_key_value: DiskVector<19>,
    from_to_label_edge: DiskVector<22>,
    ext2id: DiskVector<16>,

    tensor_keys: HashMap<u32, TensorKeyMeta>,
    non_tensor_keys: HashSet<u32>,
    tensor_writers: HashMap<(u32, bool), BulkTensorWriter>,
    graph_dir: PathBuf,
}

impl BulkImporter {
    pub fn new(config: ImportConfig) -> Result<Self> {
        let (node_name, node_label, node_key_value, edge_key_value, from_to_label_edge, ext2id) =
            if let Some(temp_dir) = &config.temp_dir {
                (
                    DiskVector::new_with_temp_dir(temp_dir, config.mem_limit_tuples)?,
                    DiskVector::new_with_temp_dir(temp_dir, config.mem_limit_tuples)?,
                    DiskVector::new_with_temp_dir(temp_dir, config.mem_limit_tuples)?,
                    DiskVector::new_with_temp_dir(temp_dir, config.mem_limit_tuples)?,
                    DiskVector::new_with_temp_dir(temp_dir, config.mem_limit_tuples)?,
                    DiskVector::new_with_temp_dir(temp_dir, config.mem_limit_tuples)?,
                )
            } else {
                (
                    DiskVector::new_in_memory(),
                    DiskVector::new_in_memory(),
                    DiskVector::new_in_memory(),
                    DiskVector::new_in_memory(),
                    DiskVector::new_in_memory(),
                    DiskVector::new_in_memory(),
                )
            };

        Ok(Self {
            config,
            ext_bytes2id: HashMap::new(),
            label2id: HashMap::new(),
            key2id: HashMap::new(),
            labels_vec: Vec::new(),
            keys_vec: Vec::new(),
            node_name2id: HashMap::new(),
            node_count: 0,
            edge_count: 0,
            node_label_count: 0,
            node_key_count: 0,
            edge_key_count: 0,
            parsing_errors: 0,
            error_messages: Vec::new(),
            node_name,
            node_label,
            node_key_value,
            edge_key_value,
            from_to_label_edge,
            ext2id,
            tensor_keys: HashMap::new(),
            non_tensor_keys: HashSet::new(),
            tensor_writers: HashMap::new(),
            graph_dir: PathBuf::new(),
        })
    }

    pub fn config(&self) -> &ImportConfig {
        &self.config
    }

    /// Performs the bulk import from `input_text` into `db_path` (a graph folder containing
    /// `graph.db` and sibling tensor files, or an explicit `.db` file path).
    pub fn import_from_str<P: AsRef<Path>>(
        &mut self,
        input_text: &str,
        db_path: P,
    ) -> Result<ImportSummary> {
        let (graph_dir, db_file_path) = resolve_graph_paths(db_path.as_ref());
        std::fs::create_dir_all(&graph_dir)?;
        self.graph_dir = graph_dir;
        let mut db_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&db_file_path)?;

        // Reserve Page 0 (placeholder 4096 zeroed bytes)
        let page0_buf = [0u8; PAGE_SIZE];
        db_file.write_all(&page0_buf)?;

        let mut external_writer = ExternalWriter::new(PAGE_SIZE as u64);

        // Phase 1: Parse input tokens
        self.parse_quad_model(input_text, &mut db_file, &mut external_writer)?;

        // Flush sidecar tensor writers and record final slot counts
        for (&(key_id, is_edge), tw) in &mut self.tensor_writers {
            tw.finish()?;
            if let Some(meta) = self.tensor_keys.get_mut(&key_id) {
                if is_edge {
                    meta.edge_slot_count = tw.slot_count;
                } else {
                    meta.node_slot_count = tw.slot_count;
                }
            }
        }
        self.tensor_writers.clear();

        let (first_str_page, last_str_page) = external_writer.finish(&mut db_file)?;

        // Convert external blobs (strings, lists, dicts) into ext2id records: Record<16>
        for (bytes, offset) in &self.ext_bytes2id {
            let len16 = std::cmp::min(bytes.len(), u16::MAX as usize) as u16;
            let h = hash64(bytes);

            let mut rec = [0u8; 16];
            rec[0..2].copy_from_slice(&len16.to_be_bytes());
            rec[2..10].copy_from_slice(&h.to_be_bytes());
            rec[10] = ((offset >> 40) & 0xFF) as u8;
            rec[11] = ((offset >> 32) & 0xFF) as u8;
            rec[12] = ((offset >> 24) & 0xFF) as u8;
            rec[13] = ((offset >> 16) & 0xFF) as u8;
            rec[14] = ((offset >> 8) & 0xFF) as u8;
            rec[15] = (offset & 0xFF) as u8;

            self.ext2id.push(Record::new(rec))?;
        }

        self.ext2id.finish_appends()?;
        self.node_name.finish_appends()?;
        self.node_label.finish_appends()?;
        self.node_key_value.finish_appends()?;
        self.edge_key_value.finish_appends()?;
        self.from_to_label_edge.finish_appends()?;

        // Phase 2 & 3: Permute, Sort & Bulk-load the 14 B+Trees
        let mut current_page = if last_str_page > 0 {
            last_str_page + 1
        } else {
            1
        };

        // 1. ext2id: Bpt<16>
        let p_ext2id: [usize; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let r_ext = self
            .ext2id
            .create_bpt(&mut db_file, &p_ext2id, current_page, NoStat)?;
        let bpt_ext2id = r_ext.root_page_number;
        current_page += r_ext.total_pages;

        // 2. node_name: Bpt<15> -> Node(6) + Name(9)
        let p_node_name: [usize; 15] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14];
        let r_nn = self
            .node_name
            .create_bpt(&mut db_file, &p_node_name, current_page, NoStat)?;
        let bpt_node_name = r_nn.root_page_number;
        current_page += r_nn.total_pages;

        // 3. name_node: Bpt<15> -> Name(9) + Node(6)
        let p_name_node: [usize; 15] = [6, 7, 8, 9, 10, 11, 12, 13, 14, 0, 1, 2, 3, 4, 5];
        let r_nm = self
            .node_name
            .create_bpt(&mut db_file, &p_name_node, current_page, NoStat)?;
        let bpt_name_node = r_nm.root_page_number;
        current_page += r_nm.total_pages;

        // 4. node_label: Bpt<10> -> Node(6) + Label(4)
        let p_node_label: [usize; 10] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9];
        let r_nl = self
            .node_label
            .create_bpt(&mut db_file, &p_node_label, current_page, NoStat)?;
        let bpt_node_label = r_nl.root_page_number;
        current_page += r_nl.total_pages;

        // 5. label_node: Bpt<10> -> Label(4) + Node(6) (Counts nodes per label)
        let p_label_node: [usize; 10] = [6, 7, 8, 9, 0, 1, 2, 3, 4, 5];
        let mut label_stat = DictCountStat::new();
        let r_ln = self.node_label.create_bpt(
            &mut db_file,
            &p_label_node,
            current_page,
            &mut label_stat,
        )?;
        label_stat.finish();
        let bpt_label_node = r_ln.root_page_number;
        current_page += r_ln.total_pages;

        // 6. node_key_value: Bpt<19> -> Node(6) + Key(4) + Value(9)
        let p_nkv: [usize; 19] = [
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
        ];
        let r_nkv = self
            .node_key_value
            .create_bpt(&mut db_file, &p_nkv, current_page, NoStat)?;
        let bpt_node_key_value = r_nkv.root_page_number;
        current_page += r_nkv.total_pages;

        // 7. key_value_node: Bpt<19> -> Key(4) + Value(9) + Node(6) (Counts nodes per key)
        let p_kvn: [usize; 19] = [
            6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 0, 1, 2, 3, 4, 5,
        ];
        let mut node_key_stat = DictCountStat::new();
        let r_kvn = self.node_key_value.create_bpt(
            &mut db_file,
            &p_kvn,
            current_page,
            &mut node_key_stat,
        )?;
        node_key_stat.finish();
        let bpt_key_value_node = r_kvn.root_page_number;
        current_page += r_kvn.total_pages;

        // 8. edge_key_value: Bpt<19> -> Edge(6) + Key(4) + Value(9)
        let p_ekv: [usize; 19] = [
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
        ];
        let r_ekv = self
            .edge_key_value
            .create_bpt(&mut db_file, &p_ekv, current_page, NoStat)?;
        let bpt_edge_key_value = r_ekv.root_page_number;
        current_page += r_ekv.total_pages;

        // 9. key_value_edge: Bpt<19> -> Key(4) + Value(9) + Edge(6) (Counts edges per key)
        let p_kve: [usize; 19] = [
            6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 0, 1, 2, 3, 4, 5,
        ];
        let mut edge_key_stat = DictCountStat::new();
        let r_kve = self.edge_key_value.create_bpt(
            &mut db_file,
            &p_kve,
            current_page,
            &mut edge_key_stat,
        )?;
        edge_key_stat.finish();
        let bpt_key_value_edge = r_kve.root_page_number;
        current_page += r_kve.total_pages;

        // 10. from_to_label_edge: Bpt<22> -> From(6) + To(6) + Label(4) + Edge(6)
        let p_ftle: [usize; 22] = [
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21,
        ];
        let r_ftle =
            self.from_to_label_edge
                .create_bpt(&mut db_file, &p_ftle, current_page, NoStat)?;
        let bpt_from_to_label_edge = r_ftle.root_page_number;
        current_page += r_ftle.total_pages;

        // 11. to_label_from_edge: Bpt<22> -> To(6) + Label(4) + From(6) + Edge(6)
        let p_tlfe: [usize; 22] = [
            6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 0, 1, 2, 3, 4, 5, 16, 17, 18, 19, 20, 21,
        ];
        let r_tlfe =
            self.from_to_label_edge
                .create_bpt(&mut db_file, &p_tlfe, current_page, NoStat)?;
        let bpt_to_label_from_edge = r_tlfe.root_page_number;
        current_page += r_tlfe.total_pages;

        // 12. label_from_to_edge: Bpt<22> -> Label(4) + From(6) + To(6) + Edge(6) (Counts edges per label)
        let p_lfte: [usize; 22] = [
            12, 13, 14, 15, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 16, 17, 18, 19, 20, 21,
        ];
        let mut edge_label_stat = DictCountStat::new();
        let r_lfte = self.from_to_label_edge.create_bpt(
            &mut db_file,
            &p_lfte,
            current_page,
            &mut edge_label_stat,
        )?;
        edge_label_stat.finish();
        let bpt_label_from_to_edge = r_lfte.root_page_number;
        current_page += r_lfte.total_pages;

        // 13. label_to_from_edge: Bpt<22> -> Label(4) + To(6) + From(6) + Edge(6)
        let p_ltfe: [usize; 22] = [
            12, 13, 14, 15, 6, 7, 8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 16, 17, 18, 19, 20, 21,
        ];
        let r_ltfe =
            self.from_to_label_edge
                .create_bpt(&mut db_file, &p_ltfe, current_page, NoStat)?;
        let bpt_label_to_from_edge = r_ltfe.root_page_number;
        current_page += r_ltfe.total_pages;

        // 14. edge_from_to_label: Bpt<22> -> Edge(6) + From(6) + To(6) + Label(4)
        let p_eftl: [usize; 22] = [
            16, 17, 18, 19, 20, 21, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
        ];
        let r_eftl =
            self.from_to_label_edge
                .create_bpt(&mut db_file, &p_eftl, current_page, NoStat)?;
        let bpt_edge_from_to_label = r_eftl.root_page_number;
        current_page += r_eftl.total_pages;

        // Phase 4: Finalize Catalog Page 0 and write Dictionary Continuation Pages
        self.finalize_catalog(
            &mut db_file,
            bpt_node_name,
            bpt_name_node,
            bpt_node_label,
            bpt_label_node,
            bpt_node_key_value,
            bpt_key_value_node,
            bpt_edge_key_value,
            bpt_key_value_edge,
            bpt_edge_from_to_label,
            bpt_from_to_label_edge,
            bpt_to_label_from_edge,
            bpt_label_from_to_edge,
            bpt_label_to_from_edge,
            bpt_ext2id,
            first_str_page,
            last_str_page,
            label_stat.counts,
            edge_label_stat.counts,
            node_key_stat.counts,
            edge_key_stat.counts,
            current_page,
        )?;

        let final_file_size = db_file.metadata()?.len();
        let total_pages = (final_file_size / PAGE_SIZE as u64) as u32;

        Ok(ImportSummary {
            node_count: self.node_count,
            edge_count: self.edge_count,
            node_label_count: self.node_label_count,
            node_key_count: self.node_key_count,
            edge_key_count: self.edge_key_count,
            total_pages,
            parsing_errors: self.parsing_errors,
            error_messages: self.error_messages.clone(),
        })
    }

    fn get_or_create_label(&mut self, label: &str) -> u32 {
        if let Some(&id) = self.label2id.get(label) {
            id
        } else {
            let id = self.label2id.len() as u32;
            self.label2id.insert(label.to_string(), id);
            self.labels_vec.push(label.to_string());
            id
        }
    }

    fn get_or_create_key(&mut self, key: &str) -> u32 {
        if let Some(&id) = self.key2id.get(key) {
            id
        } else {
            let id = self.key2id.len() as u32;
            self.key2id.insert(key.to_string(), id);
            self.keys_vec.push(key.to_string());
            id
        }
    }

    fn get_or_create_node_id(&mut self, node_rec: Record<9>) -> Result<u64> {
        if let Some(&id) = self.node_name2id.get(&node_rec) {
            Ok(id)
        } else {
            let id = self.node_count;
            self.node_count += 1;
            self.node_name2id.insert(node_rec, id);

            let mut nn = [0u8; 15];
            nn[0] = ((id >> 40) & 0xFF) as u8;
            nn[1] = ((id >> 32) & 0xFF) as u8;
            nn[2] = ((id >> 24) & 0xFF) as u8;
            nn[3] = ((id >> 16) & 0xFF) as u8;
            nn[4] = ((id >> 8) & 0xFF) as u8;
            nn[5] = (id & 0xFF) as u8;
            nn[6..15].copy_from_slice(node_rec.as_bytes());

            self.node_name.push(Record::new(nn))?;
            Ok(id)
        }
    }

    fn intern_ext_bytes<W: Write>(
        &mut self,
        bytes: &[u8],
        writer: &mut W,
        ext_writer: &mut ExternalWriter,
    ) -> Result<u64> {
        if let Some(&off) = self.ext_bytes2id.get(bytes) {
            Ok(off)
        } else {
            let off = ext_writer.add_bytes(writer, bytes)?;
            self.ext_bytes2id.insert(bytes.to_vec(), off);
            Ok(off)
        }
    }

    fn encode_node_token<W: Write>(
        &mut self,
        tok: &Token,
        writer: &mut W,
        ext_writer: &mut ExternalWriter,
    ) -> Result<Record<9>> {
        let node_name = match tok {
            Token::Identifier(s) => {
                if !NodeName::is_valid_unquoted_string(s) {
                    return Err(DatabaseError::InvalidNodeFormat(
                        crate::storage::page::PageId::unassigned(),
                        format!(
                            "Unquoted string node name '{}' must match [A-Za-z][A-Za-z_0-9]*",
                            s
                        ),
                    ));
                }
                NodeName::String(s.clone())
            }
            Token::StringLiteral(s) => NodeName::String(s.clone()),
            Token::NodeNum(id) => NodeName::Uint64(*id),
            Token::HexId(hex_str) => NodeName::hex_from_str(hex_str)?,
            Token::Uuid(uuid_str) => NodeName::uuid_from_str(uuid_str)?,
            Token::Invalid(msg) => {
                return Err(DatabaseError::InvalidNodeFormat(
                    crate::storage::page::PageId::unassigned(),
                    msg.clone(),
                ));
            }
            _ => {
                return Err(DatabaseError::InvalidNodeFormat(
                    crate::storage::page::PageId::unassigned(),
                    format!("Invalid node identifier token: {:?}", tok),
                ));
            }
        };

        node_name.to_record(|bytes| self.intern_ext_bytes(bytes, writer, ext_writer))
    }

    fn record_parse_error(&mut self, line: usize, msg: impl Into<String>) {
        let msg = msg.into();
        eprintln!("Warning: line {}: {}", line, msg);
        self.parsing_errors += 1;
        self.error_messages.push(format!("Line {}: {}", line, msg));
    }

    fn parse_quad_model<W: Write>(
        &mut self,
        input_text: &str,
        writer: &mut W,
        ext_writer: &mut ExternalWriter,
    ) -> Result<()> {
        let mut lexer = Lexer::new(input_text);

        while let Some(tok) = lexer.next_token() {
            if tok == Token::Endline {
                continue;
            }
            let line = lexer.current_line();

            // Line starts with first node identifier
            let first_node_rec = match self.encode_node_token(&tok, writer, ext_writer) {
                Ok(r) => r,
                Err(e) => {
                    self.record_parse_error(line, e.to_string());
                    lexer.skip_to_endline();
                    continue;
                }
            };

            let next_tok = match lexer.next_token() {
                Some(t) => t,
                None => {
                    // Node with no labels or properties
                    self.get_or_create_node_id(first_node_rec)?;
                    break;
                }
            };

            if next_tok == Token::Endline {
                self.get_or_create_node_id(first_node_rec)?;
                continue;
            }

            // Check if edge line: first -> second :label [k:v]*
            if next_tok == Token::RArrow || next_tok == Token::LArrow {
                let is_right_arrow = next_tok == Token::RArrow;
                let second_tok = match lexer.next_token() {
                    Some(Token::Endline) => {
                        self.record_parse_error(line, "Expected target node after edge arrow");
                        continue;
                    }
                    Some(t) => t,
                    None => {
                        self.record_parse_error(line, "Unexpected EOF after edge arrow");
                        break;
                    }
                };

                let second_node_rec = match self.encode_node_token(&second_tok, writer, ext_writer)
                {
                    Ok(r) => r,
                    Err(e) => {
                        self.record_parse_error(line, e.to_string());
                        lexer.skip_to_endline();
                        continue;
                    }
                };

                // Expect colon
                match lexer.next_token() {
                    Some(Token::Colon) => {}
                    Some(Token::Endline) => {
                        self.record_parse_error(line, "Expected ':' and edge label");
                        continue;
                    }
                    None => {
                        self.record_parse_error(line, "Unexpected EOF: expected ':' and edge label");
                        break;
                    }
                    Some(other) => {
                        self.record_parse_error(
                            line,
                            format!("Expected ':' before edge label, found {:?}", other),
                        );
                        lexer.skip_to_endline();
                        continue;
                    }
                }

                // Expect edge label
                let label_name = match lexer.next_token() {
                    Some(Token::Identifier(s)) | Some(Token::StringLiteral(s)) => s,
                    Some(Token::Endline) => {
                        self.record_parse_error(line, "Expected edge label after ':'");
                        continue;
                    }
                    None => {
                        self.record_parse_error(line, "Unexpected EOF: expected edge label after ':'");
                        break;
                    }
                    Some(other) => {
                        self.record_parse_error(
                            line,
                            format!("Expected edge label after ':', found {:?}", other),
                        );
                        lexer.skip_to_endline();
                        continue;
                    }
                };

                let (from_id, to_id) = if is_right_arrow {
                    (
                        self.get_or_create_node_id(first_node_rec)?,
                        self.get_or_create_node_id(second_node_rec)?,
                    )
                } else {
                    (
                        self.get_or_create_node_id(second_node_rec)?,
                        self.get_or_create_node_id(first_node_rec)?,
                    )
                };

                let edge_id = self.edge_count;
                self.edge_count += 1;

                let label_id = self.get_or_create_label(&label_name);

                // from_to_label_edge: From(6) + To(6) + Label(4) + Edge(6)
                let mut ftle = [0u8; 22];
                ftle[0] = ((from_id >> 40) & 0xFF) as u8;
                ftle[1] = ((from_id >> 32) & 0xFF) as u8;
                ftle[2] = ((from_id >> 24) & 0xFF) as u8;
                ftle[3] = ((from_id >> 16) & 0xFF) as u8;
                ftle[4] = ((from_id >> 8) & 0xFF) as u8;
                ftle[5] = (from_id & 0xFF) as u8;

                ftle[6] = ((to_id >> 40) & 0xFF) as u8;
                ftle[7] = ((to_id >> 32) & 0xFF) as u8;
                ftle[8] = ((to_id >> 24) & 0xFF) as u8;
                ftle[9] = ((to_id >> 16) & 0xFF) as u8;
                ftle[10] = ((to_id >> 8) & 0xFF) as u8;
                ftle[11] = (to_id & 0xFF) as u8;

                ftle[12..16].copy_from_slice(&label_id.to_be_bytes());

                ftle[16] = ((edge_id >> 40) & 0xFF) as u8;
                ftle[17] = ((edge_id >> 32) & 0xFF) as u8;
                ftle[18] = ((edge_id >> 24) & 0xFF) as u8;
                ftle[19] = ((edge_id >> 16) & 0xFF) as u8;
                ftle[20] = ((edge_id >> 8) & 0xFF) as u8;
                ftle[21] = (edge_id & 0xFF) as u8;

                self.from_to_label_edge.push(Record::new(ftle))?;

                // Read edge properties
                self.parse_properties_for_edge(line, edge_id, &mut lexer, writer, ext_writer)?;
            } else {
                // Node line: first :label* [k:v]*
                let node_id = self.get_or_create_node_id(first_node_rec)?;
                self.parse_labels_and_properties_for_node(
                    line, node_id, next_tok, &mut lexer, writer, ext_writer,
                )?;
            }
        }

        Ok(())
    }

    fn parse_properties_for_edge<W: Write>(
        &mut self,
        line: usize,
        edge_id: u64,
        lexer: &mut Lexer<'_>,
        writer: &mut W,
        ext_writer: &mut ExternalWriter,
    ) -> Result<()> {
        while let Some(tok) = lexer.next_token() {
            match tok {
                Token::Endline => break,
                Token::Identifier(key) => {
                    match lexer.next_token() {
                        Some(Token::Colon) => {}
                        Some(Token::Endline) | None => {
                            self.record_parse_error(
                                line,
                                format!("Expected ':' after edge property key '{}'", key),
                            );
                            break;
                        }
                        Some(other) => {
                            self.record_parse_error(
                                line,
                                format!(
                                    "Expected ':' after edge property key '{}', found {:?}",
                                    key, other
                                ),
                            );
                            lexer.skip_to_endline();
                            break;
                        }
                    }

                    let val_tok = match lexer.next_token() {
                        Some(Token::Endline) | None => {
                            self.record_parse_error(
                                line,
                                format!("Expected value for edge property '{}'", key),
                            );
                            break;
                        }
                        Some(t) => t,
                    };

                    let Some((key_id, val_rec)) = self.encode_property_value(
                        line,
                        &key,
                        edge_id,
                        true,
                        val_tok,
                        lexer,
                        writer,
                        ext_writer,
                    )?
                    else {
                        break;
                    };
                    self.edge_key_count += 1;

                    // edge_key_value: Edge(6) + Key(4) + Value(9)
                    let mut ekv = [0u8; 19];
                    ekv[0] = ((edge_id >> 40) & 0xFF) as u8;
                    ekv[1] = ((edge_id >> 32) & 0xFF) as u8;
                    ekv[2] = ((edge_id >> 24) & 0xFF) as u8;
                    ekv[3] = ((edge_id >> 16) & 0xFF) as u8;
                    ekv[4] = ((edge_id >> 8) & 0xFF) as u8;
                    ekv[5] = (edge_id & 0xFF) as u8;
                    ekv[6..10].copy_from_slice(&key_id.to_be_bytes());
                    ekv[10..19].copy_from_slice(val_rec.as_bytes());

                    self.edge_key_value.push(Record::new(ekv))?;
                }
                Token::Invalid(msg) => {
                    self.record_parse_error(line, msg);
                    lexer.skip_to_endline();
                    break;
                }
                other => {
                    self.record_parse_error(
                        line,
                        format!("Unexpected token {:?} in edge properties", other),
                    );
                    lexer.skip_to_endline();
                    break;
                }
            }
        }
        Ok(())
    }

    fn parse_labels_and_properties_for_node<W: Write>(
        &mut self,
        line: usize,
        node_id: u64,
        mut current_tok: Token,
        lexer: &mut Lexer<'_>,
        writer: &mut W,
        ext_writer: &mut ExternalWriter,
    ) -> Result<()> {
        loop {
            match current_tok {
                Token::Endline => break,
                Token::Colon => {
                    // Expect label
                    match lexer.next_token() {
                        Some(Token::Identifier(lbl) | Token::StringLiteral(lbl)) => {
                            let label_id = self.get_or_create_label(&lbl);
                            self.node_label_count += 1;

                            // node_label: Node(6) + Label(4)
                            let mut nl = [0u8; 10];
                            nl[0] = ((node_id >> 40) & 0xFF) as u8;
                            nl[1] = ((node_id >> 32) & 0xFF) as u8;
                            nl[2] = ((node_id >> 24) & 0xFF) as u8;
                            nl[3] = ((node_id >> 16) & 0xFF) as u8;
                            nl[4] = ((node_id >> 8) & 0xFF) as u8;
                            nl[5] = (node_id & 0xFF) as u8;
                            nl[6..10].copy_from_slice(&label_id.to_be_bytes());

                            self.node_label.push(Record::new(nl))?;
                        }
                        Some(Token::Endline) | None => {
                            self.record_parse_error(line, "Expected label name after ':'");
                            break;
                        }
                        Some(Token::Invalid(msg)) => {
                            self.record_parse_error(line, msg);
                            lexer.skip_to_endline();
                            break;
                        }
                        Some(other) => {
                            self.record_parse_error(
                                line,
                                format!("Expected label name after ':', found {:?}", other),
                            );
                            lexer.skip_to_endline();
                            break;
                        }
                    }
                }
                Token::Identifier(key) => {
                    // Expect colon
                    match lexer.next_token() {
                        Some(Token::Colon) => {}
                        Some(Token::Endline) | None => {
                            self.record_parse_error(
                                line,
                                format!("Expected ':' after property key '{}'", key),
                            );
                            break;
                        }
                        Some(Token::Invalid(msg)) => {
                            self.record_parse_error(line, msg);
                            lexer.skip_to_endline();
                            break;
                        }
                        Some(other) => {
                            self.record_parse_error(
                                line,
                                format!(
                                    "Expected ':' after property key '{}', found {:?}",
                                    key, other
                                ),
                            );
                            lexer.skip_to_endline();
                            break;
                        }
                    }

                    let val_tok = match lexer.next_token() {
                        Some(Token::Endline) | None => {
                            self.record_parse_error(
                                line,
                                format!("Expected value for property '{}'", key),
                            );
                            break;
                        }
                        Some(t) => t,
                    };

                    let Some((key_id, val_rec)) = self.encode_property_value(
                        line,
                        &key,
                        node_id,
                        false,
                        val_tok,
                        lexer,
                        writer,
                        ext_writer,
                    )?
                    else {
                        break;
                    };
                    self.node_key_count += 1;

                    // node_key_value: Node(6) + Key(4) + Value(9)
                    let mut nkv = [0u8; 19];
                    nkv[0] = ((node_id >> 40) & 0xFF) as u8;
                    nkv[1] = ((node_id >> 32) & 0xFF) as u8;
                    nkv[2] = ((node_id >> 24) & 0xFF) as u8;
                    nkv[3] = ((node_id >> 16) & 0xFF) as u8;
                    nkv[4] = ((node_id >> 8) & 0xFF) as u8;
                    nkv[5] = (node_id & 0xFF) as u8;
                    nkv[6..10].copy_from_slice(&key_id.to_be_bytes());
                    nkv[10..19].copy_from_slice(val_rec.as_bytes());

                    self.node_key_value.push(Record::new(nkv))?;
                }
                Token::Invalid(msg) => {
                    self.record_parse_error(line, msg);
                    lexer.skip_to_endline();
                    break;
                }
                other => {
                    self.record_parse_error(
                        line,
                        format!("Unexpected token {:?} in node definition", other),
                    );
                    lexer.skip_to_endline();
                    break;
                }
            }

            match lexer.next_token() {
                Some(t) => current_tok = t,
                None => break,
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_property_value<W: Write>(
        &mut self,
        line: usize,
        key: &str,
        entity_id: u64,
        is_edge: bool,
        tok: Token,
        lexer: &mut Lexer<'_>,
        writer: &mut W,
        ext_writer: &mut ExternalWriter,
    ) -> Result<Option<(u32, Record<9>)>> {
        // Intercept tensor typed literals first so strict per-key schema is enforced
        if let Token::TypedString {
            ref datatype,
            ref value,
        } = tok
            && let Some(parsed_res) = parse_typed_tensor(datatype, value)
        {
            let tensor_val = parsed_res.map_err(|msg| {
                DatabaseError::SchemaError(format!(
                    "Line {}: Invalid {} literal for key '{}': {}",
                    line, datatype, key, msg
                ))
            })?;

            let key_id = self.get_or_create_key(key);
            if self.non_tensor_keys.contains(&key_id) {
                return Err(DatabaseError::SchemaError(format!(
                    "Line {}: Property key '{}' already stores non-tensor values and cannot store tensors",
                    line, key
                )));
            }

            let (dtype, dim, raw_bytes, norm, h32) = match &tensor_val {
                Value::TensorF32(vals) => {
                    let mut buf = Vec::with_capacity(vals.len() * 4);
                    for &v in vals.iter() {
                        let c = if v == 0.0 { 0.0f32 } else { v };
                        buf.extend_from_slice(&c.to_le_bytes());
                    }
                    (
                        TensorDType::F32,
                        vals.len() as u32,
                        buf,
                        norm_f32(vals),
                        hash32_f32(vals),
                    )
                }
                Value::TensorF64(vals) => {
                    let mut buf = Vec::with_capacity(vals.len() * 8);
                    for &v in vals.iter() {
                        let c = if v == 0.0 { 0.0f64 } else { v };
                        buf.extend_from_slice(&c.to_le_bytes());
                    }
                    (
                        TensorDType::F64,
                        vals.len() as u32,
                        buf,
                        norm_f64(vals),
                        hash32_f64(vals),
                    )
                }
                _ => unreachable!(),
            };

            if let Some(existing) = self.tensor_keys.get(&key_id) {
                if existing.dtype != dtype || existing.dim != dim {
                    return Err(DatabaseError::SchemaError(format!(
                        "Line {}: Property key '{}' expects {}[{}] tensor, got {}[{}]",
                        line, key, existing.dtype, existing.dim, dtype, dim
                    )));
                }
            } else {
                self.tensor_keys
                    .insert(key_id, TensorKeyMeta::new(key_id, dtype, dim));
            }

            let tw = match self.tensor_writers.entry((key_id, is_edge)) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(BulkTensorWriter::create(&self.graph_dir, key_id, is_edge)?)
                }
            };
            let slot_id = tw.append(entity_id, &raw_bytes, norm)?;
            return Ok(Some((key_id, Value::encode_tensor(dtype, h32, slot_id))));
        }

        // Validate and encode non-tensor value before registering the key
        let mut b = [0u8; 9];
        let val_rec = match tok {
            Token::Integer(v) => {
                b[0] = ValueDiskType::Integer as u8;
                b[1..9].copy_from_slice(&Value::encode_sortable_i64(v));
                Record::new(b)
            }
            Token::Double(v) => {
                b[0] = ValueDiskType::Double as u8;
                b[1..9].copy_from_slice(&Value::encode_sortable_f64(v));
                Record::new(b)
            }
            Token::Bool(v) => {
                b[0] = ValueDiskType::Bool as u8;
                b[1] = if v { 1 } else { 0 };
                Record::new(b)
            }
            Token::Null => {
                b[0] = ValueDiskType::Invalid as u8;
                Record::new(b)
            }
            Token::StringLiteral(s) => {
                let s_bytes = s.as_bytes();
                if s_bytes.len() <= 8 {
                    b[0] = ValueDiskType::StrInl as u8;
                    b[1..1 + s_bytes.len()].copy_from_slice(s_bytes);
                    Record::new(b)
                } else {
                    let offset = self.intern_ext_bytes(s_bytes, writer, ext_writer)?;
                    Value::encode_str_ext(s_bytes, offset)
                }
            }
            Token::TypedString { datatype, value } => {
                if let Some(res) = DateTime::parse_typed(&datatype, &value) {
                    match res {
                        Ok(dt) => {
                            b[0] = ValueDiskType::DateTime as u8;
                            b[1..9].copy_from_slice(&dt.to_bytes());
                            Record::new(b)
                        }
                        Err(msg) => {
                            self.record_parse_error(
                                line,
                                format!("Invalid {} literal '{}': {}", datatype, value, msg),
                            );
                            lexer.skip_to_endline();
                            return Ok(None);
                        }
                    }
                } else {
                    // Fall back to external string for arbitrary datatypes
                    let offset = self.intern_ext_bytes(value.as_bytes(), writer, ext_writer)?;
                    Value::encode_str_ext(value.as_bytes(), offset)
                }
            }
            Token::LBracket => match parse_list_value(lexer, 0) {
                Ok(elems) => {
                    let encoded = Value::encode_list_bytes(&elems);
                    let offset = self.intern_ext_bytes(&encoded, writer, ext_writer)?;
                    Value::encode_list_ext(offset)
                }
                Err(err) => {
                    self.record_parse_error(
                        line,
                        format!("Invalid list value for property '{}': {}", key, err.reason),
                    );
                    if !err.hit_endline {
                        lexer.skip_to_endline();
                    }
                    return Ok(None);
                }
            },
            Token::LBrace => match parse_dict_value(lexer, 0) {
                Ok(map) => {
                    let encoded = Value::encode_dict_bytes(&map);
                    let offset = self.intern_ext_bytes(&encoded, writer, ext_writer)?;
                    Value::encode_dict_ext(offset)
                }
                Err(err) => {
                    self.record_parse_error(
                        line,
                        format!("Invalid dict value for property '{}': {}", key, err.reason),
                    );
                    if !err.hit_endline {
                        lexer.skip_to_endline();
                    }
                    return Ok(None);
                }
            },
            Token::Identifier(s) => {
                self.record_parse_error(
                    line,
                    format!(
                        "Expected quoted string or literal value for property '{}', found unquoted identifier '{}'",
                        key, s
                    ),
                );
                lexer.skip_to_endline();
                return Ok(None);
            }
            Token::HexId(s) => {
                self.record_parse_error(
                    line,
                    format!(
                        "Expected quoted string or literal value for property '{}', found bare hex literal '{}'",
                        key, s
                    ),
                );
                lexer.skip_to_endline();
                return Ok(None);
            }
            Token::Uuid(s) => {
                self.record_parse_error(
                    line,
                    format!(
                        "Expected quoted string or literal value for property '{}', found bare UUID '{}'",
                        key, s
                    ),
                );
                lexer.skip_to_endline();
                return Ok(None);
            }
            Token::Invalid(msg) => {
                self.record_parse_error(
                    line,
                    format!("Invalid value for property '{}': {}", key, msg),
                );
                lexer.skip_to_endline();
                return Ok(None);
            }
            Token::Endline => {
                self.record_parse_error(
                    line,
                    format!("Expected value for property '{}', found end of line", key),
                );
                return Ok(None);
            }
            other => {
                self.record_parse_error(
                    line,
                    format!("Invalid value token {:?} for property '{}'", other, key),
                );
                lexer.skip_to_endline();
                return Ok(None);
            }
        };

        // Non-tensor value: reject if this key is already registered as a tensor property
        let key_id = self.get_or_create_key(key);
        if let Some(existing) = self.tensor_keys.get(&key_id) {
            return Err(DatabaseError::SchemaError(format!(
                "Line {}: Property key '{}' is a {}[{}] tensor property and cannot store non-tensor values",
                line, key, existing.dtype, existing.dim
            )));
        }
        self.non_tensor_keys.insert(key_id);

        Ok(Some((key_id, val_rec)))
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_catalog(
        &self,
        db_file: &mut File,
        bpt_node_name: u32,
        bpt_name_node: u32,
        bpt_node_label: u32,
        bpt_label_node: u32,
        bpt_node_key_value: u32,
        bpt_key_value_node: u32,
        bpt_edge_key_value: u32,
        bpt_key_value_edge: u32,
        bpt_edge_from_to_label: u32,
        bpt_from_to_label_edge: u32,
        bpt_to_label_from_edge: u32,
        bpt_label_from_to_edge: u32,
        bpt_label_to_from_edge: u32,
        bpt_ext2id: u32,
        first_str_page: u32,
        last_str_page: u32,
        node_label_counts: HashMap<u32, u64>,
        edge_label_counts: HashMap<u32, u64>,
        node_key_counts: HashMap<u32, u64>,
        edge_key_counts: HashMap<u32, u64>,
        mut next_free_page: u32,
    ) -> Result<()> {
        let mut page0 = [0u8; PAGE_SIZE];

        // Magic number & versions
        page0[0..8].copy_from_slice(&MAGIC_NUMBER);
        page0[8] = MAJOR_VERSION;
        page0[9] = MINOR_VERSION;
        page0[10] = PATCH_VERSION;

        // B+Trees root page IDs
        write_u32(&mut page0, OFFSET_BPT_NODE_NAME, bpt_node_name);
        write_u32(&mut page0, OFFSET_BPT_NAME_NODE, bpt_name_node);
        write_u32(&mut page0, OFFSET_BPT_NODE_LABEL, bpt_node_label);
        write_u32(&mut page0, OFFSET_BPT_LABEL_NODE, bpt_label_node);
        write_u32(&mut page0, OFFSET_BPT_NODE_KEY_VALUE, bpt_node_key_value);
        write_u32(&mut page0, OFFSET_BPT_KEY_VALUE_NODE, bpt_key_value_node);
        write_u32(&mut page0, OFFSET_BPT_EDGE_KEY_VALUE, bpt_edge_key_value);
        write_u32(&mut page0, OFFSET_BPT_KEY_VALUE_EDGE, bpt_key_value_edge);
        write_u32(
            &mut page0,
            OFFSET_BPT_EDGE_FROM_TO_LABEL,
            bpt_edge_from_to_label,
        );
        write_u32(
            &mut page0,
            OFFSET_BPT_FROM_TO_LABEL_EDGE,
            bpt_from_to_label_edge,
        );
        write_u32(
            &mut page0,
            OFFSET_BPT_TO_LABEL_FROM_EDGE,
            bpt_to_label_from_edge,
        );
        write_u32(
            &mut page0,
            OFFSET_BPT_LABEL_FROM_TO_EDGE,
            bpt_label_from_to_edge,
        );
        write_u32(
            &mut page0,
            OFFSET_BPT_LABEL_TO_FROM_EDGE,
            bpt_label_to_from_edge,
        );
        write_u32(&mut page0, OFFSET_BPT_EXT2ID, bpt_ext2id);

        // String blocks & GC
        write_u32(&mut page0, OFFSET_FIRST_STR_PAGE, first_str_page);
        write_u32(&mut page0, OFFSET_LAST_STR_PAGE, last_str_page);
        write_u32(&mut page0, OFFSET_GC_PAGE, 0);

        // Counters
        write_u64(&mut page0, OFFSET_NODE_COUNT, self.node_count);
        write_u64(&mut page0, OFFSET_EDGE_COUNT, self.edge_count);
        write_u64(&mut page0, OFFSET_NODE_LABEL_COUNT, self.node_label_count);
        write_u64(&mut page0, OFFSET_NODE_KEY_COUNT, self.node_key_count);
        write_u64(&mut page0, OFFSET_EDGE_KEY_COUNT, self.edge_key_count);
        write_u64(&mut page0, OFFSET_DELETED_NODES, 0);
        write_u64(&mut page0, OFFSET_DELETED_EDGES, 0);

        // Serialize dictionary stats entries
        let mut current_offset = OFFSET_START_STATS;
        let mut current_buf = page0;
        let mut continuation_pages = Vec::new();

        let mut write_dict_entry = |buf: &mut [u8; PAGE_SIZE],
                                    stat_type: StatType,
                                    name: &str,
                                    id: u32,
                                    n_count: u64,
                                    e_count: u64,
                                    cur_off: &mut usize|
         -> Result<()> {
            let name_bytes = name.as_bytes();
            let item_size = 1 + 2 + name_bytes.len() + 4 + 8 + 8;

            if *cur_off + item_size > OFFSET_NEXT_CATALOG_PAGE {
                let next_page_num = next_free_page;
                next_free_page += 1;
                buf[*cur_off] = StatType::PageEnd as u8;
                write_u32(buf, OFFSET_NEXT_CATALOG_PAGE, next_page_num);
                continuation_pages.push(*buf);

                *buf = [0u8; PAGE_SIZE];
                *cur_off = 0;
            }

            buf[*cur_off] = stat_type as u8;
            let len_u16 = name_bytes.len() as u16;
            buf[*cur_off + 1..*cur_off + 3].copy_from_slice(&len_u16.to_le_bytes());
            buf[*cur_off + 3..*cur_off + 3 + name_bytes.len()].copy_from_slice(name_bytes);

            let id_offset = *cur_off + 3 + name_bytes.len();
            write_u32(buf, id_offset, id);
            write_u64(buf, id_offset + 4, n_count);
            write_u64(buf, id_offset + 12, e_count);

            *cur_off += item_size;
            Ok(())
        };

        // Write labels
        for (i, name) in self.labels_vec.iter().enumerate() {
            let id = i as u32;
            let n_count = node_label_counts.get(&id).copied().unwrap_or(0);
            let e_count = edge_label_counts.get(&id).copied().unwrap_or(0);
            write_dict_entry(
                &mut current_buf,
                StatType::Label,
                name,
                id,
                n_count,
                e_count,
                &mut current_offset,
            )?;
        }

        // Write keys
        for (i, name) in self.keys_vec.iter().enumerate() {
            let id = i as u32;
            let n_count = node_key_counts.get(&id).copied().unwrap_or(0);
            let e_count = edge_key_counts.get(&id).copied().unwrap_or(0);
            write_dict_entry(
                &mut current_buf,
                StatType::Key,
                name,
                id,
                n_count,
                e_count,
                &mut current_offset,
            )?;
        }

        // Write tensor key metadata entries sorted by key_id
        let mut tkeys: Vec<&TensorKeyMeta> = self.tensor_keys.values().collect();
        tkeys.sort_by_key(|m| m.key_id);
        for meta in tkeys {
            const ITEM_SIZE: usize = 1 + 4 + 1 + 4 + 4 + 4 + 4 + 4;
            if current_offset + ITEM_SIZE > OFFSET_NEXT_CATALOG_PAGE {
                let next_page_num = next_free_page;
                next_free_page += 1;
                current_buf[current_offset] = StatType::PageEnd as u8;
                write_u32(&mut current_buf, OFFSET_NEXT_CATALOG_PAGE, next_page_num);
                continuation_pages.push(current_buf);
                current_buf = [0u8; PAGE_SIZE];
                current_offset = 0;
            }
            let mut pos = current_offset;
            current_buf[pos] = StatType::TensorKey as u8;
            pos += 1;
            write_u32(&mut current_buf, pos, meta.key_id);
            pos += 4;
            current_buf[pos] = meta.dtype as u8;
            pos += 1;
            write_u32(&mut current_buf, pos, meta.dim);
            pos += 4;
            write_u32(&mut current_buf, pos, meta.node_slot_count);
            pos += 4;
            write_u32(&mut current_buf, pos, meta.node_free_head);
            pos += 4;
            write_u32(&mut current_buf, pos, meta.edge_slot_count);
            pos += 4;
            write_u32(&mut current_buf, pos, meta.edge_free_head);
            current_offset += ITEM_SIZE;
        }

        // Finalize last page
        if current_offset < OFFSET_NEXT_CATALOG_PAGE {
            current_buf[current_offset] = StatType::PageEnd as u8;
        }
        write_u32(&mut current_buf, OFFSET_NEXT_CATALOG_PAGE, 0);

        if continuation_pages.is_empty() {
            // Only Page 0 was needed
            db_file.seek(SeekFrom::Start(0))?;
            db_file.write_all(&current_buf)?;
        } else {
            // Write Page 0
            db_file.seek(SeekFrom::Start(0))?;
            db_file.write_all(&continuation_pages[0])?;

            // Seek to the end to append continuation pages
            db_file.seek(SeekFrom::End(0))?;
            for page in &continuation_pages[1..] {
                db_file.write_all(page)?;
            }
            db_file.write_all(&current_buf)?;
        }

        db_file.flush()?;
        Ok(())
    }
}

const MAX_PARSE_DEPTH: usize = 256;

struct ParseValueError {
    hit_endline: bool,
    reason: String,
}

impl ParseValueError {
    fn new(hit_endline: bool, reason: impl Into<String>) -> Self {
        Self {
            hit_endline,
            reason: reason.into(),
        }
    }
}

fn parse_nested_value(
    tok: Token,
    lexer: &mut Lexer<'_>,
    depth: usize,
) -> std::result::Result<Value, ParseValueError> {
    if depth > MAX_PARSE_DEPTH {
        return Err(ParseValueError::new(false, "maximum nesting depth exceeded"));
    }
    match tok {
        Token::Integer(v) => Ok(Value::Int(v)),
        Token::Double(v) => Ok(Value::Double(v)),
        Token::Bool(v) => Ok(Value::Bool(v)),
        Token::Null => Ok(Value::Null),
        Token::StringLiteral(s) => Ok(Value::string(s)),
        Token::TypedString { datatype, value } => {
            if let Some(res) = DateTime::parse_typed(&datatype, &value) {
                match res {
                    Ok(dt) => Ok(Value::DateTime(dt)),
                    Err(msg) => Err(ParseValueError::new(
                        false,
                        format!("invalid {} literal '{}': {}", datatype, value, msg),
                    )),
                }
            } else if let Some(res) = parse_typed_tensor(&datatype, &value) {
                match res {
                    Ok(v) => Ok(v),
                    Err(msg) => Err(ParseValueError::new(
                        false,
                        format!("invalid {} literal '{}': {}", datatype, value, msg),
                    )),
                }
            } else {
                Ok(Value::string(value))
            }
        }
        Token::LBracket => Ok(Value::List(parse_list_value(lexer, depth + 1)?)),
        Token::LBrace => Ok(Value::Dict(parse_dict_value(lexer, depth + 1)?)),
        Token::Identifier(s) => Err(ParseValueError::new(
            false,
            format!("expected quoted string or literal value, found unquoted identifier '{}'", s),
        )),
        Token::HexId(s) => Err(ParseValueError::new(
            false,
            format!("expected quoted string or literal value, found bare hex literal '{}'", s),
        )),
        Token::Uuid(s) => Err(ParseValueError::new(
            false,
            format!("expected quoted string or literal value, found bare UUID '{}'", s),
        )),
        Token::Invalid(msg) => Err(ParseValueError::new(false, msg)),
        Token::Endline => Err(ParseValueError::new(true, "unexpected end of line")),
        other => Err(ParseValueError::new(
            false,
            format!("unexpected token {:?}", other),
        )),
    }
}

fn parse_list_value(
    lexer: &mut Lexer<'_>,
    depth: usize,
) -> std::result::Result<Vec<Value>, ParseValueError> {
    if depth > MAX_PARSE_DEPTH {
        return Err(ParseValueError::new(false, "maximum nesting depth exceeded"));
    }
    let mut elems = Vec::new();
    let mut tok = match lexer.next_token() {
        Some(Token::RBracket) => return Ok(elems),
        Some(Token::Endline) | None => {
            return Err(ParseValueError::new(true, "unterminated list (expected ']')"));
        }
        Some(t) => t,
    };

    loop {
        elems.push(parse_nested_value(tok, lexer, depth)?);
        match lexer.next_token() {
            Some(Token::Comma) => {
                tok = match lexer.next_token() {
                    Some(Token::Endline) | None => {
                        return Err(ParseValueError::new(
                            true,
                            "unexpected end of line after ',' in list",
                        ));
                    }
                    Some(t) => t,
                };
            }
            Some(Token::RBracket) => return Ok(elems),
            Some(Token::Endline) | None => {
                return Err(ParseValueError::new(true, "unterminated list (expected ']')"));
            }
            Some(other) => {
                return Err(ParseValueError::new(
                    false,
                    format!("expected ',' or ']' in list, found {:?}", other),
                ));
            }
        }
    }
}

fn parse_dict_value(
    lexer: &mut Lexer<'_>,
    depth: usize,
) -> std::result::Result<BTreeMap<String, Value>, ParseValueError> {
    if depth > MAX_PARSE_DEPTH {
        return Err(ParseValueError::new(false, "maximum nesting depth exceeded"));
    }
    let mut map = BTreeMap::new();
    let mut key_tok = match lexer.next_token() {
        Some(Token::RBrace) => return Ok(map),
        Some(Token::Endline) | None => {
            return Err(ParseValueError::new(true, "unterminated dict (expected '}')"));
        }
        Some(t) => t,
    };

    loop {
        let key = match key_tok {
            Token::StringLiteral(k) | Token::Identifier(k) => k,
            Token::Endline => {
                return Err(ParseValueError::new(true, "unexpected end of line in dict"));
            }
            other => {
                return Err(ParseValueError::new(
                    false,
                    format!("expected dict key, found {:?}", other),
                ));
            }
        };

        match lexer.next_token() {
            Some(Token::Colon) => {}
            Some(Token::Endline) | None => {
                return Err(ParseValueError::new(
                    true,
                    format!("expected ':' after dict key '{}'", key),
                ));
            }
            Some(other) => {
                return Err(ParseValueError::new(
                    false,
                    format!("expected ':' after dict key '{}', found {:?}", key, other),
                ));
            }
        }

        let val_tok = match lexer.next_token() {
            Some(Token::Endline) | None => {
                return Err(ParseValueError::new(
                    true,
                    format!("expected value for dict key '{}'", key),
                ));
            }
            Some(t) => t,
        };
        let val = parse_nested_value(val_tok, lexer, depth)?;
        map.insert(key, val);

        match lexer.next_token() {
            Some(Token::Comma) => {
                key_tok = match lexer.next_token() {
                    Some(Token::Endline) | None => {
                        return Err(ParseValueError::new(
                            true,
                            "unexpected end of line after ',' in dict",
                        ));
                    }
                    Some(t) => t,
                };
            }
            Some(Token::RBrace) => return Ok(map),
            Some(Token::Endline) | None => {
                return Err(ParseValueError::new(true, "unterminated dict (expected '}')"));
            }
            Some(other) => {
                return Err(ParseValueError::new(
                    false,
                    format!("expected ',' or '}}' in dict, found {:?}", other),
                ));
            }
        }
    }
}
