import type { Metadata } from "next";
import { Geist, Geist_Mono } from "next/font/google";
import "./globals.css";

const geistSans = Geist({ variable: "--font-sans", subsets: ["latin"] });
const geistMono = Geist_Mono({ variable: "--font-geist-mono", subsets: ["latin"] });

export const metadata: Metadata = {
  title: "belo-agent · compras con reglas",
  description:
    "Una capa de reglas entre cualquier agente de IA y tu plata en belo: el modelo propone, las reglas deciden, vos confirmás.",
};

export default function RootLayout({ children }: LayoutProps<"/">) {
  return (
    <html lang="es" className={`dark ${geistSans.variable} ${geistMono.variable} antialiased`}>
      <body className="min-h-full bg-zinc-950 font-sans">{children}</body>
    </html>
  );
}
