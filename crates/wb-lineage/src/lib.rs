//! `wb-lineage`: lineage graphs (design/01-architecture.md, "Crates"; issue WB-034).
//!
//! Turns rows already fetched from `system.tables`, `system.databases`, `system.dictionaries`,
//! `system.view_refreshes` and `clickhousectl cloud clickpipe list <SERVICE_ID> --json` into a typed [`Graph`],
//! lays it out left to right ([`layout()`], WB-035), and overlays throughput and errors on it
//! ([`overlay()`], WB-038). Pure: no IO, no UI, no SQL execution. WB-035 fetches the rows and draws the graph.

mod engines;
mod extract;
pub mod ids;
pub mod infra;
pub mod layout;
mod model;
pub mod overlay;
pub mod sql;

pub use extract::extract;
pub use extract::pipe_state_word;
pub use layout::{EdgeRoute, Layout, LayoutOptions, NodeBox, RankBand, layout};
pub use model::{
    ClickPipeRow, DatabaseRow, Diagnostic, DictionaryRow, Edge, EdgeId, EdgeKind, ExtractOptions,
    Graph, Inputs, Node, NodeFlags, NodeId, NodeKind, NodeState, NodeStats, PipeDatabase,
    PipeDestination, PipeKafka, PipeKinesis, PipeMongo, PipeObjectStorage, PipePubSub, PipeSource,
    PipeTableMapping, RefreshRow, Role, ServerFacts, TableRow,
};
pub use overlay::{
    Availability, EdgeMetrics, MetricBasis, MetricRows, NodeMetrics, Overlay, format_rate, overlay,
};
