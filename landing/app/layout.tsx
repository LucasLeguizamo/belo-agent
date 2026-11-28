import type { Metadata } from "next";
import { Geist, Geist_Mono } from "next/font/google";
import "./globals.css";

const geistSans = Geist({ variable: "--font-sans", subsets: ["latin"] });
const geistMono = Geist_Mono({ variable: "--font-geist-mono", subsets: ["latin"] });

export const metadata: Metadata = {
  title: "belo-agent · asesoría y compras con reglas sobre belo",
  description:
    "Una capa de reglas entre cualquier agente de IA (Grok, Instinct, Claude) y tu plata en belo: te perfila, te arma presupuesto y plan de ahorro, y compra entradas. El modelo propone, las reglas deciden, vos confirmás.",
};

export default function RootLayout({ children }: LayoutProps<"/">) {
  return (
    <html lang="es" suppressHydrationWarning className={`dark ${geistSans.variable} ${geistMono.variable} antialiased`}>
      <head>
        {/* Marca que hay JS antes de pintar: el demo se reproduce sin parpadear; sin JS se ve completo. */}
        <script dangerouslySetInnerHTML={{ __html: "document.documentElement.classList.add('js')" }} />
        <link rel="alternate" type="text/plain" href="/llms.txt" title="Guía para agentes" />
      </head>
      <body className="min-h-full bg-zinc-950 font-sans">{children}</body>
    </html>
  );
}
