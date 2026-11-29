# Imagen para Render (o cualquier host con Docker). Solo el servidor `belo-agent`.
FROM rust:1-slim-bookworm AS build
WORKDIR /app
COPY . .
RUN cargo build --release --locked --bin belo-agent

FROM debian:bookworm-slim
# ponytail: rustls trae sus propias raíces; ca-certificates queda por si alguna dependencia usa las del sistema.
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /app/target/release/belo-agent /usr/local/bin/belo-agent
ENV HOST=0.0.0.0 PORT=10000
EXPOSE 10000
CMD ["belo-agent"]
