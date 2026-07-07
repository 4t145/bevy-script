//! BevyScript LSP server binary.

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    bs_lsp::run().await
}
