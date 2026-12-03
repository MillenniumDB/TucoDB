use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_id_iter::assign_range::AssignRange;
use crate::storage::bplus_tree::{BPlusTree, BptIter, Record};

pub struct IndexScan<const N: usize> {
    bpt: BPlusTree<N>,
    assign_ranges: Vec<Box<dyn AssignRange<N>>>,
    iter: Option<BptIter<N>>,
}

impl<const N: usize> IndexScan<N> {
    pub fn new(bpt: BPlusTree<N>, assign_ranges: Vec<Box<dyn AssignRange<N>>>) -> Self {
        Self {
            bpt,
            assign_ranges,
            iter: None,
        }
    }
}

impl<const N: usize> std::fmt::Debug for IndexScan<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct(&format!("IndexScan<{}>", N))
            .field("assign_ranges", &self.assign_ranges)
            .finish()
    }
}

impl<const N: usize> BindingIdIter for IndexScan<N> {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.reset(ctx)
    }

    fn reset(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;

        let mut min = Record::<N>::zero();
        let mut max = Record::<N>::max_value();

        for range in &self.assign_ranges {
            range.assign_min(ctx, &mut min);
            range.assign_max(ctx, &mut max);
        }

        self.iter = Some(self.bpt.get_range(&min, &max)?);
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if let Some(it) = &mut self.iter
            && let Some(rec_res) = it.next()
        {
            let rec = rec_res?;
            for range in &self.assign_ranges {
                range.assign(ctx, &rec);
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        for range in &self.assign_ranges {
            range.assign_null(ctx);
        }
    }
}
