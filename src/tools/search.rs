//! Tool search: where [`Tool::ToolSearch`](super::Tool) runs.

use crate::wire_enum::wire_enum;

wire_enum! {
    /// Where a tool search runs.
    ///
    /// # Wire Format
    ///
    /// Serializes as lowercase strings: `"server"`, `"client"`.
    pub enum ToolSearchExecution {
        /// The API searches the deferred tools itself.
        Server = "server",
        /// The model calls a search function the caller answers.
        Client = "client",
    }
    unknown(execution_type, unknown_execution_type)
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
