import { Demo } from "@/components/demo";

const REPO = "https://github.com/LucasLeguizamo/belo-agent";

const pillars = [
  {
    tag: "01",
    title: "Reglas claras",
    body: "Presupuesto del mes, hasta cuánto compra sin preguntar, máximo de entradas y un botón de pausa. Viven en código determinista (policy.rs, con tests), no en el prompt.",
  },
  {
    tag: "02",
    title: "Control humano",
    body: "Si una compra supera tu límite o el presupuesto, queda pendiente hasta que la apruebes. Y aunque las reglas la dejen pasar, belo siempre te pide el código del correo.",
  },
  {
    tag: "03",
    title: "Transparencia",
    body: "Cada operación deja una explicación en lenguaje simple: qué compró, cuánto en COP y USD, por qué, quién la aprobó y cuánto presupuesto te queda.",
  },
];

const steps = [
  ["Cualquier agente", "Grok, Claude o el tuyo se conecta por MCP con un token. Solo puede buscar, consultar y proponer."],
  ["Precio real", "El servidor vuelve a leer el precio de FreeTicket. El modelo nunca decide ni el monto ni el destino."],
  ["Las reglas deciden", "Automática, pendiente de tu aprobación o rechazada con el motivo explicado."],
  ["Confirmás en belo", "Cotización con destino fijo y código por correo. Vence a los 15 minutos."],
  ["Te explica", "El agente cuenta qué hizo, cuánto gastó y cuánto te queda."],
];

const status = [
  ["Catálogo, precios y cupo de FreeTicket", "Real"],
  ["Reglas, aprobación y explicaciones", "Real"],
  ["MCP propio para agentes externos (Grok, Claude…) con token", "Real"],
  ["Pago en belo con código por correo (BELO_MODE=real)", "Real"],
  ["CLI belo para agentes con terminal", "Real"],
  ["Billetera simulada como plan B (BELO_MODE=sim)", "Simulada"],
  ["Orden de compra en FreeTicket", "Simulada"],
];

export default function Home() {
  return (
    <main className="relative overflow-hidden">
      <div className="pointer-events-none absolute inset-x-0 top-0 h-[600px] bg-[radial-gradient(ellipse_at_top,rgba(16,185,129,0.18),transparent_60%)]" />

      <section className="relative mx-auto grid max-w-6xl gap-12 px-6 pt-24 pb-20 lg:grid-cols-[1fr_1.1fr] lg:items-center">
        <div>
          <p className="mb-4 text-sm font-medium text-emerald-400">Reto de banca agéntica · belo</p>
          <h1 className="text-5xl font-semibold tracking-tight text-balance text-white sm:text-6xl">
            El modelo propone.
            <br />
            Las reglas deciden.
            <br />
            <span className="text-emerald-400">Vos confirmás.</span>
          </h1>
          <p className="mt-6 max-w-lg text-lg text-zinc-400">
            Una capa de reglas entre cualquier agente de IA y tu plata en belo. Compra entradas
            dentro de los límites que ponés, te pide permiso cuando importa y te explica qué hizo.
          </p>
          <div className="mt-8 flex flex-wrap gap-3">
            <a href="#demo" className="rounded-full bg-emerald-400 px-5 py-2.5 text-sm font-medium text-zinc-950 hover:bg-emerald-300">
              Probar la demo
            </a>
            <a href={REPO} className="rounded-full border border-white/15 px-5 py-2.5 text-sm font-medium text-white hover:bg-white/5">
              Código en GitHub
            </a>
          </div>
        </div>
        <div id="demo" className="scroll-mt-8">
          <Demo />
          <p className="mt-3 text-center text-xs text-zinc-500">
            Demo interactiva con datos de ejemplo. Aprobá o rechazá la compra.
          </p>
        </div>
      </section>

      <section className="mx-auto max-w-6xl px-6 py-20">
        <h2 className="text-sm font-medium text-emerald-400">Cómo cumplimos el reto</h2>
        <p className="mt-2 max-w-2xl text-3xl font-semibold tracking-tight text-white">
          Los tres criterios del jurado, resueltos en código y no en el prompt.
        </p>
        <div className="mt-10 grid gap-4 md:grid-cols-3">
          {pillars.map((p) => (
            <div key={p.tag} className="rounded-2xl border border-white/10 bg-white/[0.02] p-6">
              <span className="font-mono text-xs text-zinc-500">{p.tag}</span>
              <h3 className="mt-3 text-xl font-semibold text-white">{p.title}</h3>
              <p className="mt-2 text-sm leading-relaxed text-zinc-400">{p.body}</p>
            </div>
          ))}
        </div>
      </section>

      <section className="mx-auto max-w-6xl px-6 py-20">
        <h2 className="text-sm font-medium text-emerald-400">Cómo funciona</h2>
        <ol className="mt-8 grid gap-4 md:grid-cols-5">
          {steps.map(([t, b], i) => (
            <li key={t} className="relative rounded-2xl border border-white/10 p-5">
              <span className="flex size-7 items-center justify-center rounded-full bg-emerald-400/10 font-mono text-xs text-emerald-400">
                {i + 1}
              </span>
              <h3 className="mt-4 font-semibold text-white">{t}</h3>
              <p className="mt-1 text-sm text-zinc-400">{b}</p>
            </li>
          ))}
        </ol>
      </section>

      <section className="mx-auto max-w-6xl px-6 py-20">
        <h2 className="text-sm font-medium text-emerald-400">Qué es real y qué no</h2>
        <p className="mt-2 max-w-2xl text-3xl font-semibold tracking-tight text-white">Sin humo.</p>
        <div className="mt-8 divide-y divide-white/10 rounded-2xl border border-white/10">
          {status.map(([what, s]) => (
            <div key={what} className="flex items-center justify-between px-6 py-4 text-sm">
              <span className="text-zinc-300">{what}</span>
              <span
                className={
                  s === "Real"
                    ? "rounded-full bg-emerald-400/10 px-3 py-1 text-emerald-400"
                    : "rounded-full bg-amber-400/10 px-3 py-1 text-amber-400"
                }
              >
                {s}
              </span>
            </div>
          ))}
        </div>
        <p className="mt-4 text-sm text-zinc-500">
          FreeTicket cobra en COP y belo no paga esa orden directo: el pago a belo es real, la orden es simulada.
        </p>
      </section>

      <footer className="mx-auto flex max-w-6xl flex-wrap items-center justify-between gap-4 border-t border-white/10 px-6 py-10 text-sm text-zinc-500">
        <span>belo-agent · open source, MIT · Rust + Claude + MCP</span>
        <a href={REPO} className="hover:text-white">GitHub →</a>
      </footer>
    </main>
  );
}
