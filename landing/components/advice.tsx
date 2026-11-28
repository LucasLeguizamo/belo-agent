// Datos de ejemplo: un freelancer con 1.200 USD de base prudente (el menor entre el mes y el promedio de 3).
const BASE = 1200;
const split = [
  { name: "Impuestos", pct: 20, color: "bg-zinc-400" },
  { name: "Gastos fijos", pct: 40, color: "bg-zinc-600" },
  { name: "Fondo de emergencia", pct: 15, color: "bg-emerald-500" },
  { name: "Ahorro en USDC", pct: 10, color: "bg-emerald-300" },
  { name: "Entretenimiento", pct: 5, color: "bg-amber-400" },
  { name: "Libre", pct: 10, color: "bg-zinc-700" },
];

const steps = [
  ["Te perfila", "Lee tus cobros reales de 30 y 90 días, tus saldos y lo que rinden, y te hace seis preguntas. El perfil nunca es más arriesgado de lo que permiten tus números."],
  ["Reparte lo que cobrás", "Impuestos, fijos, emergencia, ahorro y salidas, en montos redondeados hacia abajo. El % de salidas es el saldo con el que el agente compra entradas."],
  ["Plan de ahorro en belo", "Deuda, impuestos, fondo de emergencia en una alcancía, metas con fecha. Solo lo que belo ofrece, y cada movimiento lo aprobás vos."],
];

const profile = [
  "PERFIL BELO · Sofi · 2026-11-28",
  "Ingreso: 1.380 (30 d) / 1.200 (prom. 3 m) USDC · estable",
  "Fijos: 480 · Deudas: 0 · Impuestos: monotributo",
  "Colchón: 960 USD = 2 meses · En pesos: 18 %",
  "Rinde hoy: USDC según tasa informada por belo",
  "Tolerancia: dinámico → Perfil aplicado: conservador",
  "  (motivo: colchón menor a 3 meses)",
  "Próximo paso: completar emergencia → 1.440 en 3 meses",
];

export function Advice() {
  return (
    <section className="mx-auto max-w-6xl px-6 py-20">
      <h2 className="max-w-2xl text-3xl font-semibold tracking-tight text-balance text-white">
        Antes de gastar, te asesora con lo que cobraste de verdad.
      </h2>
      <p className="mt-4 max-w-2xl text-zinc-400">
        Grok, Instinct o tu agente leen tu cuenta de belo en modo solo lectura y siguen tres guías. Ninguna
        mueve plata.
      </p>

      <div className="mt-12 grid gap-12 lg:grid-cols-[1fr_1.15fr]">
        <ol className="space-y-8">
          {steps.map(([t, b]) => (
            <li key={t}>
              <h3 className="font-semibold text-white">{t}</h3>
              <p className="mt-1 text-sm leading-relaxed text-zinc-400">{b}</p>
            </li>
          ))}
        </ol>

        <div className="space-y-6">
          <figure>
            <figcaption className="mb-3 flex items-baseline justify-between text-sm">
              <span className="text-zinc-300">Reparto de {BASE.toLocaleString("es-AR")} USD</span>
              <span className="text-xs text-zinc-500">datos de ejemplo</span>
            </figcaption>
            <div className="flex h-3 gap-0.5 overflow-hidden rounded-full" role="img" aria-label={split.map((s) => `${s.name} ${s.pct} %`).join(", ")}>
              {split.map((s, i) => (
                <span
                  key={s.name}
                  className={`split-seg ${s.color} h-full origin-left`}
                  style={{ width: `${s.pct}%`, ["--i" as string]: i }}
                />
              ))}
            </div>
            <ul className="mt-4 grid grid-cols-2 gap-x-6 gap-y-2 text-sm sm:grid-cols-3">
              {split.map((s) => (
                <li key={s.name} className="flex items-center gap-2">
                  <span className={`${s.color} size-2 shrink-0 rounded-full`} aria-hidden />
                  <span className="text-zinc-400">{s.name}</span>
                  <span className="ml-auto tabular-nums text-zinc-200">{((BASE * s.pct) / 100).toLocaleString("es-AR")}</span>
                </li>
              ))}
            </ul>
          </figure>

          <pre className="profile-print overflow-x-auto rounded-xl border border-white/10 bg-zinc-900/60 p-5 font-mono text-[12.5px] leading-6 text-zinc-300">
            {profile.map((l, i) => (
              <span key={i} className={i === 0 ? "block text-emerald-400" : "block"}>
                {l}
              </span>
            ))}
          </pre>
        </div>
      </div>
    </section>
  );
}
