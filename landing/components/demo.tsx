"use client";

import { useState } from "react";
import type { ToolUIPart } from "ai";
import {
  Conversation,
  ConversationContent,
  ConversationScrollButton,
} from "@/components/ai-elements/conversation";
import {
  Message,
  MessageContent,
  MessageResponse,
} from "@/components/ai-elements/message";
import {
  Tool,
  ToolContent,
  ToolHeader,
  ToolInput,
  ToolOutput,
} from "@/components/ai-elements/tool";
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

function toolState(d: Decision): ToolUIPart["state"] {
  if (d === "pendiente") return "approval-requested";
  return d === "aprobada" ? "output-available" : "output-denied";
}

export function Demo() {
  const [decision, setDecision] = useState<Decision>("pendiente");
  const state = toolState(decision);
  const approval =
    decision === "pendiente"
      ? { id: "p-1" }
      : { id: "p-1", approved: decision === "aprobada" };

  return (
    <div className="flex h-[640px] flex-col overflow-hidden rounded-2xl border border-white/10 bg-zinc-950/80 shadow-2xl shadow-emerald-500/5 backdrop-blur">
      <div className="flex items-center justify-between border-b border-white/10 px-4 py-3 text-xs text-zinc-400">
        <span className="flex items-center gap-2">
          <span className="size-2 rounded-full bg-emerald-400" />
          Agente conectado por MCP · reglas activas
        </span>
        <Button
          size="sm"
          variant="ghost"
          onClick={() => setDecision("pendiente")}
          disabled={decision === "pendiente"}
        >
          Reiniciar
        </Button>
      </div>

      <Conversation className="flex-1">
        <ConversationContent>
          <Message from="user">
            <MessageContent>¿Qué hay de comedia en Bogotá?</MessageContent>
          </Message>

          <Message from="assistant">
            <MessageContent>
              <Tool>
                <ToolHeader type="tool-buscar_eventos" state="output-available" />
                <ToolContent>
                  <ToolInput input={search.input} />
                  <ToolOutput output={search.output} errorText={undefined} />
                </ToolContent>
              </Tool>
              <MessageResponse>
                {"Encontré **2 shows**. El más barato es *Impro de los viernes* desde 38.000 COP."}
              </MessageResponse>
            </MessageContent>
          </Message>

          <Message from="user">
            <MessageContent>Comprá 4 generales para Stand Up Night</MessageContent>
          </Message>

          <Message from="assistant">
            <MessageContent>
              <Tool defaultOpen>
                <ToolHeader type="tool-proponer_compra" state={state} />
                <ToolContent>
                  <ToolInput input={proposal} />
                </ToolContent>
              </Tool>

              <Confirmation approval={approval} state={state}>
                <ConfirmationTitle>
                  <ConfirmationRequest>
                    <strong>Las reglas piden tu permiso.</strong> Cuesta 45,00 USD
                    (180.000 COP con tarifa e IVA) y tu límite para comprar sin
                    preguntar es 30,00 USD.
                  </ConfirmationRequest>
                  <ConfirmationAccepted>
                    Aprobada por vos. Ahora belo te pide el código del correo.
                  </ConfirmationAccepted>
                  <ConfirmationRejected>Rechazada por vos. No se movió plata.</ConfirmationRejected>
                </ConfirmationTitle>
                <ConfirmationActions>
                  <ConfirmationAction variant="outline" onClick={() => setDecision("rechazada")}>
                    Rechazar
                  </ConfirmationAction>
                  <ConfirmationAction onClick={() => setDecision("aprobada")}>
                    Aprobar
                  </ConfirmationAction>
                </ConfirmationActions>
              </Confirmation>

              {decision === "aprobada" && (
                <MessageResponse>
                  {
                    "**Qué hice:** pedí la cotización a belo por **45,00 USD** a la boletería. Confirmaste con el código y el pago quedó hecho.\n\n- Motivo: pediste 4 entradas generales.\n- Precio: lo leyó el servidor de FreeTicket, no yo.\n- Presupuesto del mes: te quedan **55,00 USD** de 100."
                  }
                </MessageResponse>
              )}
              {decision === "rechazada" && (
                <MessageResponse>
                  {"No compré nada. Tu presupuesto sigue en **100,00 USD**. Si querés, busco una opción que entre en tu límite."}
                </MessageResponse>
              )}
            </MessageContent>
          </Message>
        </ConversationContent>
        <ConversationScrollButton />
      </Conversation>
    </div>
  );
}
