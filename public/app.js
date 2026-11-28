const $ = (s) => document.querySelector(s);
const usd = (c) => (c / 100).toFixed(2) + " USD";
const cop = (n) => n.toLocaleString("es-CO") + " COP";
const cur = (c) => (c === "ARGt" ? "ARS" : c);
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);

function render(s) {
  $("#bal").textContent = s.wallet.usdc_cents == null ? "—" : usd(s.wallet.usdc_cents);
  $("#rate").textContent = (s.wallet.sim ? "belo simulado · " : "belo real · ") + "tasa " + s.wallet.cop_per_usd + " COP/USD";
  $("#werr").hidden = !s.wallet.error;
  $("#werr span").textContent = s.wallet.error || "";
  $("#connect").hidden = s.wallet.sim;
  $("#spent").textContent = `Gastado ${usd(s.spent_cents)} de ${usd(s.budget_cents)}`;
  $("#used").style.width = Math.min(100, (100 * s.spent_cents) / Math.max(1, s.budget_cents)) + "%";
  $("#fun").textContent = !s.rules.fun_pct ? "" : s.income_cents == null
    ? "Todavía no pude leer tus cobros en belo: uso el presupuesto fijo."
    : `${s.rules.fun_pct}% de ${usd(s.income_cents)} cobrados en 30 días = ${usd(s.budget_cents)} para salidas.`;
  const f = $("#rules");
  if (!f.contains(document.activeElement)) {
    f.budget.value = s.rules.budget_cents / 100; f.auto.value = s.rules.auto_approve_max_cents / 100;
    f.max.value = s.rules.max_tickets; f.paused.checked = s.rules.paused; f.pct.value = s.rules.fun_pct || 0;
  }
  const label = { pending_human: "espera tu aprobación", quoting: "cotizando en belo", review: "a revisar en belo", awaiting_belo: "espera confirmación en belo", executed: "comprada / convertida", rejected: "rechazada", expired: "vencida" };
  const left = (p) => { const m = Math.max(0, Math.floor((p.expires_at * 1000 - Date.now()) / 60000)); return ` · vence en ${m} min`; };
  $("#pending").innerHTML = s.proposals.length ? [...s.proposals].reverse().map((p) => `
    <div class="card ${p.status}"><span class="tag ${p.status}">${label[p.status]}</span> <span class="mut">${esc(p.agent)}${p.status === "pending_human" || p.status === "awaiting_belo" ? left(p) : ""}${p.note && (p.status === "review" || p.status === "rejected") ? `<br><span class="${p.status}">${esc(p.note)}</span>` : ""}</span><br>
      ${p.kind === "conversion" ? `<b>${esc(cur(p.swap_from))} → ${esc(cur(p.swap_to))}</b> · ${esc(p.swap_amount)} ${esc(cur(p.swap_from))}<br>
      <span class="mut">Recibís ≈ ${esc(p.swap_get)} ${esc(cur(p.swap_to))} (puede variar hasta 1 %) · tasa ${esc(p.swap_rate)} · comisión ${esc(p.swap_fee)} · vence ${new Date(p.expires_at * 1000).toLocaleTimeString()}</span><br>` : `<b>${p.quantity} × ${esc(p.ticket_type)}</b> · ${esc(p.event_name)}<br>
      <span class="mut">${cop(p.total_cop)} = ${usd(p.total_cents)}</span><br>`}
      <span class="mut">Lo que dice el agente: ${esc(p.reason)}</span>
      ${p.why_approval && p.status === "pending_human" ? `<br><span class="pendiente">${esc(p.why_approval)}</span>` : ""}
      ${p.status === "pending_human" ? `<div class="row"><button data-id="${p.id}" data-version="${p.version || 0}" data-act="approve">Aprobar</button><button class="ghost" data-id="${p.id}" data-act="reject">Rechazar</button></div>` : ""}
      ${p.status === "review" ? `<div class="row"><button class="ghost" data-id="${p.id}" data-act="close_review">Revisé en belo: no hubo movimiento</button></div>` : ""}
      ${p.status === "awaiting_belo" && p.approval_url ? `<div class="row"><a href="${esc(p.approval_url)}" target="_blank" rel="noopener">Confirmar en belo</a></div>` : ""}
      ${p.status === "awaiting_belo" && s.wallet.sim ? `<div class="row"><button data-id="${p.id}" data-act="confirm">Confirmar en belo (simulado)</button></div>` : ""}
    </div>`).join("") : '<div class="mut">Ninguna todavía.</div>';
  $("#log").innerHTML = s.log.length ? [...s.log].reverse().map((l) => `
    <div class="card"><span class="tag ${l.kind}">${l.kind}</span> <span class="mut">${esc(l.agent)} · ${new Date(l.ts * 1000).toLocaleTimeString()}</span><div style="margin-top:6px">${esc(l.text)}</div></div>`).join("") : '<div class="mut">Todavía nada.</div>';
}

// El ADMIN_TOKEN vive en una cookie HttpOnly (POST /api/login): ningún script de la página lo puede leer.
const sid = (() => { try { return sessionStorage.sid ||= crypto.randomUUID(); } catch { return "default"; } })();
let asking = false;
async function api(url, init = {}) {
  const go = () => fetch(url, { ...init, credentials: "same-origin", headers: { ...init.headers, "x-session": sid } });
  let r = await go();
  if (r.status === 401 && !asking) {
    asking = true;
    const t = prompt("Token del panel (ADMIN_TOKEN):");
    asking = false;
    if (t) {
      const l = await fetch("/api/login", { method: "POST", credentials: "same-origin", headers: { "content-type": "application/json" }, body: JSON.stringify({ token: t.trim() }) });
      if (l.ok) r = await go();
    }
  }
  return r;
}
const refresh = async () => { const r = await api("/api/state"); if (!r.ok) throw new Error((await r.json().catch(() => ({}))).error || r.status); render(await r.json()); };
const post = (url, body) => api(url, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body ?? {}) });

// `version`: la cotización que vio la persona; si cambió, el servidor responde 409 y no convierte nada.
async function decide(id, action, version) {
  const r = await post(`/api/proposals/${id}/${action}`, { version });
  if (r.ok) render(await r.json()); else { alert(await r.text()); refresh().catch(() => {}); }
}

function bubble(text, who) { const d = document.createElement("div"); d.className = "m " + who; d.textContent = text; $("#msgs").append(d); d.scrollIntoView(); return d; }

async function ask(q) {
  if (!q.trim()) return;
  bubble(q, "u"); const wait = bubble("Pensando…", "a");
  const btn = $("#send button"); btn.disabled = true;
  try {
    const r = await post("/api/chat", { message: q });
    wait.textContent = r.ok ? (await r.json()).reply : "Error: " + (await r.text());
  } finally { btn.disabled = false; refresh().catch(() => {}); }
}

$("#pending").onclick = (e) => { const b = e.target.closest("button[data-act]"); if (!b) return; if (b.dataset.act === "close_review" && !confirm("¿Revisaste en la app de belo que esta operación NO se cobró? Si se cobró, no la cierres.")) return; decide(+b.dataset.id, b.dataset.act, +b.dataset.version); };
$("#send").onsubmit = (e) => { e.preventDefault(); const t = e.target.q; ask(t.value); t.value = ""; };
$("#send").q.onkeydown = (e) => { if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); $("#send").requestSubmit(); } };
document.querySelectorAll("[data-q]").forEach((b) => (b.onclick = () => ask(b.dataset.q)));
$("#rules").onsubmit = async (e) => {
  e.preventDefault(); const f = e.target;
  const r = await post("/api/rules", { budget_cents: Math.round(f.budget.value * 100), auto_approve_max_cents: Math.round(f.auto.value * 100), max_tickets: +f.max.value, paused: f.paused.checked, fun_pct: +f.pct.value });
  if (r.ok) render(await r.json());
};
refresh().catch((e) => bubble("No se pudo abrir el panel: " + e.message, "a"));
setInterval(() => refresh().catch(() => {}), 3000);
