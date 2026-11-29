# Deploy en Render (alternativa gratis a Vercel)

Para cuando Vercel Hobby se queda sin cómputo. Render corre el mismo servidor (`belo-agent`) como proceso normal dentro de Docker: no tiene timeout por request y el loop de aprobación de belo corre sin cortes.

1. **Upstash Redis** (gratis): creá una base en [upstash.com](https://upstash.com) y copiá la *REST URL* y el *REST token*. Sin store durable, en el deploy las operaciones con plata quedan deshabilitadas. En el plan free el proceso se reinicia cuando se duerme y la memoria se pierde.
2. **Blueprint**: en Render, *New → Blueprint* y elegí este repo. Lee [`render.yaml`](../render.yaml): servicio web Docker, plan free, `ADMIN_TOKEN` generado.
3. **Variables** que pide al crear (las mismas que en [deploy-vercel.md](deploy-vercel.md#deploy-en-vercel-lo-hacés-vos)):
   - `KV_REST_API_URL`, `KV_REST_API_TOKEN`: los de Upstash.
   - `AGENT_TOKENS`, `ANTHROPIC_API_KEY`, `BELO_DESTINATION`.
   - `BELO_TOKEN_KEY`: solo con `BELO_MODE=real` (`openssl rand -base64 32`).
   - Con `real`, también `FT_API_KEY`, `FT_BUYER_NAME` y `FT_BUYER_EMAIL` (se agregan a mano en *Environment*).

   `ADMIN_TOKEN` lo ves en *Environment* del servicio. La URL pública sale sola de `RENDER_EXTERNAL_URL` (callback OAuth de belo: `<url>/api/belo/callback`). Para usar un dominio propio, definí `PUBLIC_URL`.
4. **Deploy**: el primer build compila Rust en release y tarda varios minutos. Después hace autodeploy en cada push a `main`.
5. **Prueba**: las mismas de [deploy-vercel.md](deploy-vercel.md), con `URL=https://belo-agent.onrender.com` (o el nombre que te asigne).

Notas:
- **Plan free**: el servicio se duerme a los 15 min sin tráfico y el primer request tarda ~30-60 s. Antes de una demo, abrí la URL un minuto antes.
- Local con Docker: `docker build -t belo-agent . && docker run -p 10000:10000 --env-file .env belo-agent`.
