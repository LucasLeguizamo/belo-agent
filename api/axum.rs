//! Entrada de Vercel (Rust runtime): el mismo router que en local detrás de `VercelLayer`.
use belo_agent::{app, engine, Ctx};
use tower::ServiceBuilder;
use vercel_runtime::{axum::VercelLayer, Error};

#[tokio::main]
async fn main() -> Result<(), Error> {
    engine::config_check()?;
    let svc = ServiceBuilder::new()
        .layer(VercelLayer::new())
        .service(app(Ctx::from_env()));
    vercel_runtime::run(svc).await
}
