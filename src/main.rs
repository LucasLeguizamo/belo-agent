//! Servidor: en local escucha en 127.0.0.1; en Render/Docker `HOST=0.0.0.0`. En Vercel entra por `api/axum.rs`.
use belo_agent::{app, engine, Ctx};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    engine::config_check().map_err(anyhow::Error::msg)?;
    let port = std::env::var("PORT").unwrap_or_else(|_| "8787".into());
    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let listener = tokio::net::TcpListener::bind(format!("{host}:{port}")).await?;
    println!("belo-agent en http://{host}:{port} (MCP: POST /mcp)");
    axum::serve(listener, app(Ctx::from_env())).await?;
    Ok(())
}
