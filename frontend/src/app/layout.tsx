import type { Metadata } from "next";
import { DM_Sans, Lora } from "next/font/google";
import { GeistMono } from "geist/font/mono";
import "./globals.css";
import { AppProviders } from "@/components/providers";

const lora = Lora({
  subsets: ["latin"],
  weight: ["500", "600"],
  variable: "--font-lora",
  display: "swap",
});

const dmSans = DM_Sans({
  subsets: ["latin"],
  weight: ["400", "500", "600"],
  style: ["normal", "italic"],
  variable: "--font-dm-sans",
  display: "swap",
});

export const metadata: Metadata = {
  title: "ZEO — Your private workspace",
  description:
    "Single-owner workspace for grounded document QA, deterministic spreadsheet analytics, and interactive visualizations.",
};

export default function RootLayout({
  children,
}: Readonly<{
  children: React.ReactNode;
}>) {
  return (
    <html
      lang="en"
      className={`${lora.variable} ${dmSans.variable} ${GeistMono.variable}`}
    >
      <body className="min-h-dvh bg-[var(--paper-surface)] text-[var(--paper-ink)] antialiased">
        <AppProviders>{children}</AppProviders>
      </body>
    </html>
  );
}
