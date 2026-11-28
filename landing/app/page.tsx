import { Hero } from "@/components/hero";
import { Advice } from "@/components/advice";

const REPO = "https://github.com/LucasLeguizamo/belo-agent";

const pillars = [
  {
    title: "Reglas claras",
    body: "Presupuesto del mes, hasta cuánto compra sin preguntar, máximo de entradas y un botón de pausa. Viven en código determinista (policy.rs, con tests), no en el prompt.",
  },
  {
    title: "Control humano",
    body: "Si una compra supera tu límite o el presupuesto, queda pendiente hasta que la apruebes. Y aunque las reglas la dejen pasar, belo siempre te pide el código del correo.",
  },
  {
    title: "Transparencia",
    body: "Cada operación deja una explicación en lenguaje simple: qué compró, cuánto en COP y USD, por qué, quién la aprobó y cuánto presupuesto te queda.",
  },
];

const steps = [
  ["Cualquier agente", "Grok, Instinct, Claude o el tuyo se conecta por MCP con un token. Solo puede leer, consultar y proponer."],
  ["Precio real", "El servidor vuelve a leer el precio de FreeTicket. El modelo nunca decide ni el monto ni el destino."],
  ["Las reglas deciden", "Automática, pendiente de tu aprobación o rechazada con el motivo explicado."],
  ["Confirmás en belo", "Cotización con destino fijo y código por correo. Vence a los 15 minutos."],
  ["Te explica", "El agente cuenta qué hizo, cuánto gastó y cuánto te queda. La entrada llega por correo."],
];

const status = [
  ["Catálogo, precios y cupo de FreeTicket", "Real"],
  ["Reglas, aprobación y explicaciones", "Real"],
  ["MCP propio para Grok, Instinct o Claude, con token por agente", "Real"],
  ["Pago en belo con código por correo", "Real"],
  ["Entrada emitida en FreeTicket con el QR al correo, al confirmarse el pago", "Real"],
  ["Perfil, presupuesto y plan de ahorro con tus cobros de belo", "Real"],
  ["CLI belo y guías en /llms.txt para agentes", "Real"],
  ["Billetera simulada como plan B si falla la red", "Simulada"],
];

export default function Home() {
  return (
    <main className="relative overflow-hidden">
      <div className="aurora pointer-events-none absolute inset-x-0 top-0 h-[640px]" aria-hidden />

      <header className="relative mx-auto flex max-w-6xl items-center justify-between px-6 pt-6 text-sm">
        <span className="font-semibold text-white">belo-agent</span>
        <span className="text-zinc-400">Reto de banca agéntica · belo</span>
      </header>

      <Hero />

      <section className="mx-auto max-w-6xl px-6 py-20">
        <h2 className="max-w-2xl text-3xl font-semibold tracking-tight text-balance text-white">
          Los tres criterios del jurado, resueltos en código y no en el prompt.
        </h2>
        <div className="mt-12 grid gap-10 md:grid-cols-3">
          {pillars.map((p) => (
            <div key={p.title} className="border-t border-emerald-400/30 pt-6">
              <h3 className="text-xl font-semibold text-white">{p.title}</h3>
              <p className="mt-3 text-sm leading-relaxed text-zinc-400">{p.body}</p>
            </div>
          ))}
        </div>
      </section>

      <Advice />

      <section className="mx-auto max-w-6xl px-6 py-20">
        <h2 className="text-3xl font-semibold tracking-tight text-white">Cómo funciona una compra</h2>
        <ol className="flow relative mt-12 grid gap-8 md:grid-cols-5 md:gap-4">
          <span className="flow-track" aria-hidden>
            <span className="flow-fill" />
          </span>
          {steps.map(([t, b], i) => (
            <li key={t} className="relative">
              <span className="relative z-10 flex size-7 items-center justify-center rounded-full border border-emerald-400/40 bg-zinc-950 text-xs font-medium tabular-nums text-emerald-400">
                {i + 1}
              </span>
              <h3 className="mt-4 font-semibold text-white">{t}</h3>
              <p className="mt-1 text-sm text-zinc-400">{b}</p>
            </li>
          ))}
        </ol>
      </section>

      <section className="mx-auto max-w-6xl px-6 py-20">
        <h2 className="text-3xl font-semibold tracking-tight text-white">Qué es real y qué no</h2>
        <div className="mt-8 divide-y divide-white/10 rounded-2xl border border-white/10">
          {status.map(([what, s]) => (
            <div key={what} className="flex items-center justify-between gap-4 px-6 py-4 text-sm">
              <span className="text-zinc-300">{what}</span>
              <span
                className={
                  s === "Real"
                    ? "shrink-0 rounded-full bg-emerald-400/10 px-3 py-1 text-emerald-400"
                    : "shrink-0 rounded-full bg-amber-400/10 px-3 py-1 text-amber-400"
                }
              >
                {s}
              </span>
            </div>
          ))}
        </div>
        <p className="mt-4 max-w-3xl text-sm text-zinc-500">
          FreeTicket cobra en COP y belo no paga esa orden directo: belo le transfiere USDC al organizador, vos lo
          aprobás, y recién con el pago confirmado belo-agent registra la venta en FreeTicket y te llega el QR.
        </p>
      </section>

      <footer className="mx-auto flex max-w-6xl flex-wrap items-center justify-between gap-4 border-t border-white/10 px-6 py-10 text-sm text-zinc-500">
        <span>belo-agent · open source, MIT · Rust + MCP</span>
        <span className="flex gap-6">
          <a href="/llms.txt" className="transition-colors hover:text-white">
            llms.txt
          </a>
          <a href={REPO} className="transition-colors hover:text-white">
            GitHub →
          </a>
        </span>
      </footer>
    </main>
  );
}
