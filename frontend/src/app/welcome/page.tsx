import type { Metadata } from "next";
import { WelcomeScreen } from "@/components/landing/welcome-screen";

export const metadata: Metadata = {
  title: "ZEO — Welcome",
  description: "Your private workspace for documents, numbers, and clear answers.",
};

export default function WelcomePage() {
  return <WelcomeScreen />;
}
