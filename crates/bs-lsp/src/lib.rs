//! BevyScript LSP server.
//!
//! Pipeline: source text → parse → resolve → typecheck.
//! Results are cached per-document. LSP requests query the cache.
//!
//! # Layout
//! - [`diagnostic`] — unified error → LSP diagnostic conversion
//! - [`analysis`] — document analysis cache (parse + resolve + typecheck)

pub mod analysis;
pub mod diagnostic;

use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;
use tower_lsp::lsp_types::Url;
use tower_lsp::{Client, LanguageServer, LspService, Server};

/// Entry point for the LSP server binary.
pub async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();

    let (service, socket) = LspService::new(|client| Backend {
        client,
        documents: Arc::new(RwLock::new(HashMap::new())),
    });

    Server::new(stdin, stdout, socket).serve(service).await;
    Ok(())
}

/// Per-document state.
struct DocumentState {
    analysis: analysis::Analysis,
}

#[derive(Clone)]
struct Backend {
    client: Client,
    documents: Arc<RwLock<HashMap<Url, DocumentState>>>,
}

impl Backend {
    async fn update_document(&self, uri: &Url, text: String) {
        let analysis = analysis::Analysis::new(&text);
        let diags = diagnostic::analyze_and_diagnostics(&text);

        {
            let mut docs = self.documents.write().await;
            docs.insert(uri.clone(), DocumentState { analysis });
        }

        self.client
            .publish_diagnostics(uri.clone(), diags, None)
            .await;
    }
}

#[tower_lsp::async_trait]
impl LanguageServer for Backend {
    async fn initialize(
        &self,
        _: tower_lsp::lsp_types::InitializeParams,
    ) -> Result<tower_lsp::lsp_types::InitializeResult, tower_lsp::jsonrpc::Error> {
        Ok(tower_lsp::lsp_types::InitializeResult {
            capabilities: tower_lsp::lsp_types::ServerCapabilities {
                text_document_sync: Some(tower_lsp::lsp_types::TextDocumentSyncCapability::Kind(
                    tower_lsp::lsp_types::TextDocumentSyncKind::FULL,
                )),
                hover_provider: Some(tower_lsp::lsp_types::HoverProviderCapability::Simple(true)),
                definition_provider: Some(tower_lsp::lsp_types::OneOf::Left(true)),
                completion_provider: Some(tower_lsp::lsp_types::CompletionOptions {
                    trigger_characters: Some(vec![".".to_string()]),
                    ..Default::default()
                }),
                ..Default::default()
            },
            server_info: Some(tower_lsp::lsp_types::ServerInfo {
                name: "bs-lsp".to_string(),
                version: Some("0.0.0".to_string()),
            }),
        })
    }

    async fn initialized(&self, _: tower_lsp::lsp_types::InitializedParams) {}

    async fn did_open(&self, params: tower_lsp::lsp_types::DidOpenTextDocumentParams) {
        let uri = params.text_document.uri;
        let text = params.text_document.text;
        self.update_document(&uri, text).await;
    }

    async fn did_change(&self, params: tower_lsp::lsp_types::DidChangeTextDocumentParams) {
        let uri = params.text_document.uri;
        if let Some(change) = params.content_changes.into_iter().next() {
            // Full sync only (TextDocumentSyncKind::FULL).
            self.update_document(&uri, change.text).await;
        }
    }

    async fn hover(
        &self,
        params: tower_lsp::lsp_types::HoverParams,
    ) -> Result<Option<tower_lsp::lsp_types::Hover>, tower_lsp::jsonrpc::Error> {
        let uri = params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;

        let docs = self.documents.read().await;
        let Some(state) = docs.get(&uri) else {
            return Ok(None);
        };

        let offset = state.analysis.line_index.line_col_to_byte(bs_ast::LineCol {
            line: pos.line as usize,
            col: pos.character as usize,
        });

        let Some(ty) = state.analysis.type_at(offset) else {
            return Ok(None);
        };

        let def_map = state.analysis.resolved.as_ref().map(|r| &r.def_map);
        let content = match def_map {
            Some(dm) => ty.display(dm),
            None => format!("{ty:?}"),
        };

        Ok(Some(tower_lsp::lsp_types::Hover {
            contents: tower_lsp::lsp_types::HoverContents::Markup(
                tower_lsp::lsp_types::MarkupContent {
                    kind: tower_lsp::lsp_types::MarkupKind::Markdown,
                    value: format!("`{content}`"),
                },
            ),
            range: None,
        }))
    }

    async fn goto_definition(
        &self,
        _params: tower_lsp::lsp_types::GotoDefinitionParams,
    ) -> Result<Option<tower_lsp::lsp_types::GotoDefinitionResponse>, tower_lsp::jsonrpc::Error>
    {
        Ok(None)
    }

    async fn completion(
        &self,
        _params: tower_lsp::lsp_types::CompletionParams,
    ) -> Result<Option<tower_lsp::lsp_types::CompletionResponse>, tower_lsp::jsonrpc::Error> {
        Ok(None)
    }

    async fn shutdown(&self) -> Result<(), tower_lsp::jsonrpc::Error> {
        Ok(())
    }
}
