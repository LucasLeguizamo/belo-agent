# Conectar un agente externo (Grok, Claude, cualquier cliente MCP)

belo-agent es una capa de reglas entre un agente y belo. El agente externo se conecta por MCP y **solo puede proponer y consultar**. Aprobar, rechazar, confirmar, cambiar reglas y pausar son del humano, en el panel.

- URL: `https://<tu-proyecto>.vercel.app/mcp` (local: `http://localhost:8787/mcp`)
- Transporte: Streamable HTTP, sin estado, respuestas JSON (sin SSE). `GET /mcp` da 405.
- Autenticación: `Authorization: Bearer <token>`. Los tokens se definen en el servidor con `AGENT_TOKENS="Grok:<token>,Claude Desktop:<token>"` (24+ caracteres cada uno, únicos). El nombre queda registrado como autor de cada propuesta en el panel.
- Herramientas: `ver_reglas`, `buscar_eventos {q?, city?}`, `ver_disponibilidad {slug}`, `proponer_compra {slug, ticket_type_id, qty, reason}`, `estado_compra {id}`.

Generá un token largo por agente (`openssl rand -hex 24`) y revocalo sacándolo de `AGENT_TOKENS`.

## Probar con curl

```bash
URL=https://<tu-proyecto>.vercel.app/mcp
TOKEN=<tu token de agente>

curl -s $URL -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'

curl -s $URL -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ver_reglas","arguments":{}}}'
```

Sin token o con uno desconocido responde 401 con `WWW-Authenticate: Bearer`.

## Grok

- **grok.com**: conector personalizado con la URL de arriba y el token como bearer, si el conector lo permite.
- **API de xAI**: herramienta MCP remota con `server_url` (la URL de arriba) y el token en `authorization`. Detalle en <https://docs.x.ai/developers/tools/remote-mcp>.

## Claude

- **Claude Code**: `claude mcp add --transport http belo-agent $URL --header "Authorization: Bearer $TOKEN"`.
- **claude.ai (conector personalizado) / Claude Desktop**: agregá la URL como conector remoto. Si el cliente solo ofrece OAuth y no acepta un bearer fijo, no va a poder autenticarse (todavía no hay OAuth: ver abajo); en ese caso usá Claude Code o la API.
- **API de Claude (MCP connector)**: en `mcp_servers` poné `{"type":"url","url":"<URL>","name":"belo-agent","authorization_token":"<TOKEN>"}`.

## Cualquier cliente MCP

Cualquier cliente que hable Streamable HTTP y pueda mandar un header `Authorization: Bearer` sirve. El método `initialize` devuelve en `instructions` cómo funciona el servidor.

## Qué NO está probado

No se corrió ninguna prueba de punta a punta con Grok ni con Claude: lo verificado es el protocolo con tests automáticos y curl local. Los pasos de cada cliente siguen su documentación y pueden cambiar.

ponytail: tokens por variable de entorno; tokens administrados desde el panel y OAuth, después.
