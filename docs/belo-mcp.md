# belo MCP (guía oficial hackathon 27/11, resumida)

- URL: `https://b2b.belo.app/mcp` · HTTP · OAuth con registro dinámico (sin client ID/secreto).
- Claude Code: `claude mcp add --transport http belo https://b2b.belo.app/mcp` → `/mcp` → belo → autenticar.
- Login con Google (si el mail de belo es Gmail) o código por correo. El mail tiene que estar dado de alta por belo.
- Permisos: "Consultar" tildado; "Operar" (transferir, convertir, retirar por pix) destildado por defecto. Tool sin permiso = no se tildó → reconectar.
- Mover plata = 2 pasos: el agente pide cotización → link de belo (destino, monto, comisión) → la persona pide código por correo y confirma. El agente se entera solo. Link vence a los 15 min; si venció, nueva cotización. Montos chicos.
- Puede: saldos, direcciones de depósito, movimientos, contactos, alcancías; transferir a belo (belotag/mail), CVU/CBU/alias, dirección cripto; convertir monedas; retirar por pix.
- Desconectar: quitar el conector; el acceso dura 15 min más.
- Errores: "No encontramos tu cuenta" (Google con otro mail → usar código), "No pudimos iniciar sesión" (mail no dado de alta), 429 (esperar 1 min). ChatGPT web y Grok no conectan.
