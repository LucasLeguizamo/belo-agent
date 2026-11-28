# Landing de belo-agent

Página para presentar la solución: cómo cumple el reto (reglas claras, control humano, transparencia), cómo funciona, qué es real y qué está simulado, y una demo interactiva del chat con aprobación hecha con [AI Elements](https://elements.ai-sdk.dev) (componentes sobre AI SDK UI).

La demo está guionada (no llama a ningún modelo ni mueve plata) y usa datos de ejemplo.

```bash
pnpm install
pnpm dev     # http://localhost:3000
pnpm lint && pnpm build
```

Deploy: proyecto de Vercel aparte con **Root Directory = `landing`**. El deploy del servidor Rust la ignora (`.vercelignore`).
