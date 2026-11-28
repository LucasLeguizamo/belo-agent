"use client";

import { useState } from "react";
import { Demo, type Phase } from "@/components/demo";

const REPO = "https://github.com/LucasLeguizamo/belo-agent";

// Cada línea del titular se enciende cuando el demo llega a esa fase: el mismo flujo, dicho y mostrado.
const lines: { text: string; at: Phase }[] = [
  { text: "El modelo propone.", at: "propone" },
  { text: "Las reglas deciden.", at: "deciden" },
  { text: "Vos confirmás.", at: "confirmas" },
];
const order: Phase[] = ["inicio", "propone", "deciden", "confirmas"];

export function Hero() {
  const [phase, setPhase] = useState<Phase>("inicio");
  const reached = order.indexOf(phase);

  return (
    <section className="relative mx-auto grid max-w-6xl gap-12 px-6 pt-16 pb-24 lg:grid-cols-[1fr_1.1fr] lg:items-center">
      <div>
        <h1 className="text-5xl font-semibold tracking-tight text-balance sm:text-6xl">
          {lines.map((l, i) => {
            const on = phase === "inicio" || order.indexOf(l.at) <= reached;
            const last = i === lines.length - 1;
            return (
              <span
                key={l.text}
                data-on={on}
                className={`hero-line block transition-[color,filter] duration-500 ease-[cubic-bezier(0.16,1,0.3,1)] ${
                  on ? (last ? "text-emerald-400" : "text-white") : "text-zinc-700 blur-[0.5px]"
                }`}
                style={{ animationDelay: `${120 + i * 140}ms` }}
              >
                {l.text}
              </span>
            );
          })}
        </h1>
        <p className="mt-6 max-w-lg text-lg text-pretty text-zinc-400">
          Una capa de reglas entre cualquier agente de IA y tu plata en belo. Perfila lo que cobrás,
          te arma presupuesto y plan de ahorro, y compra entradas dentro de los límites que ponés.
          Te pide permiso cuando importa y te explica qué hizo.
        </p>
        <div className="mt-8 flex flex-wrap gap-3">
          <a
            href="#demo"
            className="rounded-full bg-emerald-400 px-5 py-2.5 text-sm font-medium text-zinc-950 transition-[background-color,transform] duration-150 hover:bg-emerald-300 active:scale-[0.97]"
          >
            Ver la demo
          </a>
          <a
            href={REPO}
            className="rounded-full border border-white/15 px-5 py-2.5 text-sm font-medium text-white transition-[background-color,transform] duration-150 hover:bg-white/5 active:scale-[0.97]"
          >
            Código en GitHub
          </a>
        </div>
      </div>
      <div id="demo" className="min-w-0 scroll-mt-8">
        <Demo onPhase={setPhase} />
        <p className="mt-3 text-center text-xs text-zinc-500">
          Demo interactiva con datos de ejemplo. Aprobá o rechazá la compra.
        </p>
      </div>
    </section>
  );
}
