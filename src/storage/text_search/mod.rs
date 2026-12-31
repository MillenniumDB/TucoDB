pub mod index;
pub mod normalize;
pub mod tokenize;
pub mod trie;

pub use index::{
    TextIndex, TextIndexBuildSummary, TextIndexConfig, TextIndexHook, TextSearchHit, TokenMatch,
    compute_token_score,
};
pub use normalize::{NormalizeType, nfkd_casefold};
pub use tokenize::TokenizeType;
pub use trie::{PagedTrie, SearchType, TrieMatch, TriePtr};
