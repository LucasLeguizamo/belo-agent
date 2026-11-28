"use client";

import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import type { ToolUIPart } from "ai";
import { animate, AnimatePresence, motion, useInView, useReducedMotion } from "motion/react";
import {
  Conversation,
  ConversationContent,
  ConversationScrollButton,
} from "@/components/ai-elements/conversation";
import { Message, MessageContent, MessageResponse } from "@/components/ai-elements/message";
import { Tool, ToolContent, ToolHeader, ToolInput, ToolOutput } from "@/components/ai-elements/tool";
import {
  Confirmation,
  ConfirmationAccepted,
  ConfirmationAction,
  ConfirmationActions,
  ConfirmationRejected,
  ConfirmationRequest,
  ConfirmationTitle,
} from "@/components/ai-elements/confirmation";
import { Button } from "@/components/ui/button";

// ponytail: conversación guionada, sin modelo detrás. Datos ilustrativos; el flujo
// (reglas → aprobación → belo) es el mismo que corre src/engine.rs.
type Decision = "pendiente" | "aprobada" | "rechazada";
export type Phase = "inicio" | "propone" | "deciden" | "confirmas";

const search = {
  input: { q: "comedia", city: "Bogotá" },
  output: [
    { slug: "stand-up-night", nombre: "Stand Up Night", desde: "45.000 COP" },
    { slug: "impro-viernes", nombre: "Impro de los viernes", desde: "38.000 COP" },
  ],
};

const proposal = {
  slug: "stand-up-night",
  ticket_type_id: "general",
  qty: 4,
  reason: "La persona pidió 4 entradas generales",
};

// Guion: cada paso aparece cuando el anterior "terminó", como un agente de verdad.
// 0 nada · 1 pregunta · 2 busca · 3 encontró · 4 pide compra · 5 propone · 6 las reglas frenan
const LAST = 6;
const BEAT = [0, 350, 750, 900, 900, 650, 800];

const BUDGET = 100;
const SPENT = 45;

function toolState(stage: number, d: Decision): ToolUIPart["state"] {
  if (stage < 6) return "input-available";
  if (d === "pendiente") return "approval-requested";
  return d === "aprobada" ? "output-available" : "output-denied";
}

const enter = {
  initial: { opacity: 0, y: 10, filter: "blur(4px)" },
  animate: { opacity: 1, y: 0, filter: "blur(0px)" },
  transition: { duration: 0.45, ease: [0.16, 1, 0.3, 1] as const },
};

function Step({ show, children }: { show: boolean; children: React.ReactNode }) {
  return <AnimatePresence initial={false}>{show && <motion.div {...enter}>{children}</motion.div>}</AnimatePresence>;
}

/** Número que cuenta hasta su nuevo valor: el presupuesto baja a la vista, no salta. */
function Amount({ value }: { value: number }) {
  const ref = useRef<HTMLSpanElement>(null);
  const prev = useRef(value);
  const reduce = useReducedMotion();
  useEffect(() => {
    const el = ref.current;
    const from = prev.current;
    prev.current = value;
    if (!el || reduce || from === value) {
      if (el) el.textContent = fmt(value);
      return;
    }
    const c = animate(from, value, {
      duration: 0.9,
      ease: [0.16, 1, 0.3, 1],
      onUpdate: (v) => (el.textContent = fmt(v)),
    });
    return () => c.stop();
  }, [value, reduce]);
  return <span ref={ref}>{fmt(value)}</span>;
}

const noop = () => () => {};
const fmt = (v: number) => v.toLocaleString("es-AR", { minimumFractionDigits: 2, maximumFractionDigits: 2 });

export function Demo({ onPhase }: { onPhase?: (p: Phase) => void }) {
  const root = useRef<HTMLDivElement>(null);
  const inView = useInView(root, { once: true, amount: 0.4 });
  const reduce = useReducedMotion();
  const [stage, setStage] = useState(LAST); // sin JS se ve completo; al entrar en pantalla se reproduce
  const [run, setRun] = useState(0);
  const [decision, setDecision] = useState<Decision>("pendiente");
  const [playing, setPlaying] = useState(false);
  const hydrated = useSyncExternalStore(
    noop,
    () => true,
    () => false,
  );
  const armed = hydrated && (reduce || playing);

  useEffect(() => {
    if (!inView || reduce) return;
    const timers: ReturnType<typeof setTimeout>[] = [
      setTimeout(() => {
        setStage(0);
        setPlaying(true);
      }, 0),
    ];
    let t = 0;
    for (let s = 1; s <= LAST; s++) {
      t += BEAT[s];
      timers.push(setTimeout(() => setStage(s), t));
    }
    return () => timers.forEach(clearTimeout);
  }, [inView, reduce, run]);

  useEffect(() => {
    if (!onPhase || !inView || !armed) return;
    if (decision !== "pendiente") onPhase("confirmas");
    else if (stage >= 6) onPhase("deciden");
    else onPhase("propone");
  }, [stage, decision, inView, onPhase, armed]);

  const state = toolState(stage, decision);
  const approval = decision === "pendiente" ? { id: "p-1" } : { id: "p-1", approved: decision === "aprobada" };
  const left = decision === "aprobada" ? BUDGET - SPENT : BUDGET;

  const replay = () => {
    setDecision("pendiente");
    setRun((r) => r + 1);
  };

  return (
    <div
      ref={root}
      data-armed={armed}
      className="demo-shell flex h-[640px] flex-col overflow-hidden rounded-2xl border border-white/10 bg-zinc-950/80 shadow-[0_30px_80px_-20px_rgba(0,0,0,0.7)]"
    >
      <div className="flex items-center justify-between gap-4 border-b border-white/10 px-4 py-3 text-xs text-zinc-400">
        <div className="flex min-w-0 flex-1 flex-col gap-1.5">
          <span className="flex items-center gap-2">
            <span className="live-dot relative size-2 rounded-full bg-emerald-400" />
            Agente por MCP · reglas activas
          </span>
          <div className="flex items-center gap-2" aria-live="polite">
            <div
              className="h-1 w-28 overflow-hidden rounded-full bg-white/10"
              role="meter"
              aria-label="Presupuesto del mes que queda"
              aria-valuemin={0}
              aria-valuemax={BUDGET}
              aria-valuenow={left}
            >
              <div
                className="h-full origin-left rounded-full bg-emerald-400 transition-transform duration-[900ms] ease-[cubic-bezier(0.16,1,0.3,1)]"
                style={{ transform: `scaleX(${left / BUDGET})` }}
              />
            </div>
            <span className="tabular-nums text-zinc-300">
              <Amount value={left} /> de {BUDGET} USD
            </span>
          </div>
        </div>
        <Button size="sm" variant="ghost" onClick={replay} disabled={playing && stage < LAST}>
          Repetir
        </Button>
      </div>

      <Conversation className="flex-1">
        <ConversationContent>
          <Step show={stage >= 1}>
            <Message from="user">
              <MessageContent>¿Qué hay de comedia en Bogotá?</MessageContent>
            </Message>
          </Step>

          <Step show={stage >= 2}>
            <Message from="assistant">
              <MessageContent>
                <Tool>
                  <ToolHeader type="tool-buscar_eventos" state={stage >= 3 ? "output-available" : "input-available"} />
                  <ToolContent>
                    <ToolInput input={search.input} />
                    <ToolOutput output={search.output} errorText={undefined} />
                  </ToolContent>
                </Tool>
                <Step show={stage >= 3}>
                  <MessageResponse>
                    {"Encontré **2 shows**. El más barato es *Impro de los viernes* desde 38.000 COP."}
                  </MessageResponse>
                </Step>
              </MessageContent>
            </Message>
          </Step>

          <Step show={stage >= 4}>
            <Message from="user">
              <MessageContent>Comprá 4 generales para Stand Up Night</MessageContent>
            </Message>
          </Step>

          <Step show={stage >= 5}>
            <Message from="assistant">
              <MessageContent>
                <Tool defaultOpen>
                  <ToolHeader type="tool-proponer_compra" state={state} />
                  <ToolContent>
                    <ToolInput input={proposal} />
                  </ToolContent>
                </Tool>

                <Step show={stage >= 6}>
                  <div className="rule-gate rounded-lg" data-decided={decision !== "pendiente"}>
                    <Confirmation approval={approval} state={state}>
                      <ConfirmationTitle>
                        <ConfirmationRequest>
                          <strong>Las reglas piden tu permiso.</strong> Cuesta 45,00 USD (180.000 COP con
                          tarifa e IVA) y tu límite para comprar sin preguntar es 30,00 USD.
                        </ConfirmationRequest>
                        <ConfirmationAccepted>Aprobada por vos. Ahora belo te pide el código del correo.</ConfirmationAccepted>
                        <ConfirmationRejected>Rechazada por vos. No se movió plata.</ConfirmationRejected>
                      </ConfirmationTitle>
                      <ConfirmationActions>
                        <ConfirmationAction variant="outline" onClick={() => setDecision("rechazada")}>
                          Rechazar
                        </ConfirmationAction>
                        <ConfirmationAction onClick={() => setDecision("aprobada")}>Aprobar</ConfirmationAction>
                      </ConfirmationActions>
                    </Confirmation>
                  </div>
                </Step>

                <Step show={decision === "aprobada"}>
                  <MessageResponse>
                    {
                      "**Qué hice:** pedí la cotización a belo por **45,00 USD** a la boletería. Confirmaste con el código, belo cobró y la entrada se emitió en FreeTicket: el QR te llega por correo.\n\n- Motivo: pediste 4 entradas generales.\n- Precio: lo leyó el servidor de FreeTicket, no yo.\n- Presupuesto del mes: te quedan **55,00 USD** de 100."
                    }
                  </MessageResponse>
                </Step>
                <Step show={decision === "rechazada"}>
                  <MessageResponse>
                    {"No compré nada. Tu presupuesto sigue en **100,00 USD**. Si querés, busco una opción que entre en tu límite."}
                  </MessageResponse>
                </Step>
              </MessageContent>
            </Message>
          </Step>
        </ConversationContent>
        <ConversationScrollButton />
      </Conversation>
    </div>
  );
}
