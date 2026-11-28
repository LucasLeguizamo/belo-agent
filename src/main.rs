//! Servidor local: solo escucha en 127.0.0.1. En Vercel entra por `api/axum.rs`.
use belo_agent::{app, engine, Ctx};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    engine::config_check().map_err(anyhow::Error::msg)?;
    let port = std::env::var("PORT").unwrap_or_else(|_| "8787".into());
    let listener = tokio::net::TcpListener::bind(format!("127.0.0.1:{port}")).await?;
    println!("belo-agent en http://localhost:{port} (MCP: POST /mcp)");
    axum::serve(listener, app(Ctx::from_env())).await?;
    Ok(())
}
