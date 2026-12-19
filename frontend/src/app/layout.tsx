import type { Metadata } from "next";
import { GeistSans } from "geist/font/sans";
import { GeistMono } from "geist/font/mono";
import "./globals.css";
import { AppProviders } from "@/components/providers";

export const metadata: Metadata = {
  title: "ZEO — Intelligence in motion",
  description:
    "Single-owner workspace for grounded document QA, deterministic spreadsheet analytics, and interactive visualizations.",
};

export default function RootLayout({
  children,
}: Readonly<{
  children: React.ReactNode;
}>) {
  return (
    <html lang="en" className={`${GeistSans.variable} ${GeistMono.variable}`}>
      <body className="min-h-dvh bg-[var(--titanium)] text-[var(--graphite)] antialiased">
        <AppProviders>{children}</AppProviders>
      </body>
    </html>
  );
}
