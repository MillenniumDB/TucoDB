use std::fmt;

use crate::query::context::ExecutionContext;
use crate::storage::bplus_tree::Record;

pub trait AssignRange<const N: usize>: fmt::Debug + Send + Sync {
    fn assign_min(&self, ctx: &ExecutionContext, out: &mut Record<N>);
    fn assign_max(&self, ctx: &ExecutionContext, out: &mut Record<N>);
    fn assign(&self, ctx: &mut ExecutionContext, record: &Record<N>);
    fn assign_null(&self, ctx: &mut ExecutionContext);
}

#[derive(Clone, Debug)]
pub struct Term<const N: usize, const M: usize> {
    pub term: [u8; M],
    pub record_pos: usize,
}

impl<const N: usize, const M: usize> Term<N, M> {
    pub fn new(term: [u8; M], record_pos: usize) -> Self {
        Self { term, record_pos }
    }
}

impl<const N: usize, const M: usize> AssignRange<N> for Term<N, M> {
    fn assign_min(&self, _ctx: &ExecutionContext, out: &mut Record<N>) {
        out[self.record_pos..self.record_pos + M].copy_from_slice(&self.term);
    }

    fn assign_max(&self, _ctx: &ExecutionContext, out: &mut Record<N>) {
        out[self.record_pos..self.record_pos + M].copy_from_slice(&self.term);
    }

    fn assign(&self, _ctx: &mut ExecutionContext, _record: &Record<N>) {}

    fn assign_null(&self, _ctx: &mut ExecutionContext) {}
}

#[derive(Clone, Debug)]
pub struct InputVar<const N: usize, const M: usize> {
    pub binding_id_pos: usize,
    pub record_pos: usize,
}

impl<const N: usize, const M: usize> InputVar<N, M> {
    pub fn new(binding_id_pos: usize, record_pos: usize) -> Self {
        Self {
            binding_id_pos,
            record_pos,
        }
    }
}

impl<const N: usize, const M: usize> AssignRange<N> for InputVar<N, M> {
    fn assign_min(&self, ctx: &ExecutionContext, out: &mut Record<N>) {
        let bytes = ctx.binding_id.read_bytes::<M>(self.binding_id_pos);
        out[self.record_pos..self.record_pos + M].copy_from_slice(&bytes);
    }

    fn assign_max(&self, ctx: &ExecutionContext, out: &mut Record<N>) {
        let bytes = ctx.binding_id.read_bytes::<M>(self.binding_id_pos);
        out[self.record_pos..self.record_pos + M].copy_from_slice(&bytes);
    }

    fn assign(&self, _ctx: &mut ExecutionContext, _record: &Record<N>) {}

    fn assign_null(&self, _ctx: &mut ExecutionContext) {}
}

#[derive(Clone, Debug)]
pub struct OutputVar<const N: usize, const M: usize> {
    pub binding_id_pos: usize,
    pub record_pos: usize,
}

impl<const N: usize, const M: usize> OutputVar<N, M> {
    pub fn new(binding_id_pos: usize, record_pos: usize) -> Self {
        Self {
            binding_id_pos,
            record_pos,
        }
    }
}

impl<const N: usize, const M: usize> AssignRange<N> for OutputVar<N, M> {
    fn assign_min(&self, _ctx: &ExecutionContext, out: &mut Record<N>) {
        out[self.record_pos..self.record_pos + M].fill(0x00);
    }

    fn assign_max(&self, _ctx: &ExecutionContext, out: &mut Record<N>) {
        out[self.record_pos..self.record_pos + M].fill(0xFF);
    }

    fn assign(&self, ctx: &mut ExecutionContext, record: &Record<N>) {
        let bytes: &[u8; M] = record[self.record_pos..self.record_pos + M]
            .try_into()
            .unwrap();
        ctx.binding_id.write_bytes::<M>(self.binding_id_pos, bytes);
    }

    fn assign_null(&self, ctx: &mut ExecutionContext) {
        ctx.binding_id.fill_zeros(self.binding_id_pos, M);
    }
}
