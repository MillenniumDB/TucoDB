use crate::storage::bplus_tree::record::Record;

/// Represents a split result returned from an insertion into a child node.
/// In this B+Tree, a leaf split can produce either a single split (1 key, 1 child pointer)
/// or a double split (2 keys, 2 child pointers).
/// Child pointers are encoded as:
/// - positive (> 0): pointer to a leaf page number
/// - negative (< 0): pointer to a directory page number (-pointer)
#[derive(Debug, Clone)]
pub struct BPlusTreeSplit<const N: usize> {
    pub record: Record<N>,
    pub encoded_page_number: i32,

    pub record2: Record<N>,
    pub encoded_page_number2: i32,
    pub double_split: bool,
}

impl<const N: usize> BPlusTreeSplit<N> {
    pub fn single(record: Record<N>, encoded_page_number: i32) -> Self {
        Self {
            record,
            encoded_page_number,
            record2: Record::zero(),
            encoded_page_number2: 0,
            double_split: false,
        }
    }

    pub fn double(
        record: Record<N>,
        encoded_page_number: i32,
        record2: Record<N>,
        encoded_page_number2: i32,
    ) -> Self {
        Self {
            record,
            encoded_page_number,
            record2,
            encoded_page_number2,
            double_split: true,
        }
    }
}
