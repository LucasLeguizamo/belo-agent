# belo MCP (guía oficial hackathon 27/11, resumida)

- URL: `https://b2b.belo.app/mcp` · HTTP · OAuth con registro dinámico (sin client ID/secreto).
- Claude Code: `claude mcp add --transport http belo https://b2b.belo.app/mcp` → `/mcp` → belo → autenticar. Si falla con "Dynamic Client Registration rejected (HTTP 403)", ver abajo.
- Login con Google (si el mail de belo es Gmail) o código por correo. El mail tiene que estar dado de alta por belo.
- Permisos: "Consultar" tildado; "Operar" (transferir, convertir, retirar por pix) destildado por defecto. Tool sin permiso = no se tildó → reconectar.
- Mover plata = 2 pasos: el agente pide cotización → link de belo (destino, monto, comisión) → la persona pide código por correo y confirma. El agente se entera solo. Link vence a los 15 min; si venció, nueva cotización. Montos chicos.
- Puede: saldos, direcciones de depósito, movimientos, contactos, alcancías; transferir a belo (belotag/mail), CVU/CBU/alias, dirección cripto; convertir monedas; retirar por pix.
- Desconectar: quitar el conector; el acceso dura 15 min más.
- Errores: "No encontramos tu cuenta" (Google con otro mail → usar código), "No pudimos iniciar sesión" (mail no dado de alta), 429 (esperar 1 min). ChatGPT web y Grok no conectan.

## Fix: "Dynamic Client Registration rejected (HTTP 403)" en Claude Code

Cloudflare bloquea el registro automático que hace Claude Code (devuelve 403 con HTML). El servidor de OAuth real es `https://bifrost.belo.app` y su `/oauth/register` sí acepta el registro hecho a mano. Se registra un cliente propio y se le pasa a Claude Code:

```bash
CID=$(curl -s -X POST https://bifrost.belo.app/oauth/register \
  -H 'content-type: application/json' \
  -d '{"client_name":"Claude Code","redirect_uris":["http://localhost:33418/callback"],"grant_types":["authorization_code","refresh_token"],"response_types":["code"],"token_endpoint_auth_method":"none"}' \
  | python3 -c 'import sys,json;print(json.load(sys.stdin)["client_id"])')
claude mcp remove belo 2>/dev/null
claude mcp add --transport http --client-id "$CID" --callback-port 33418 belo https://b2b.belo.app/mcp
```

Después: `/mcp` → belo → Authenticate. En la consola del navegador aparece un error de CSP sobre `static.cloudflareinsights.com/beacon.min.js`: es inofensivo y no afecta el login.
