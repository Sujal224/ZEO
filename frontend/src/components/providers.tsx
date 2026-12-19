"use client";

import { useEffect, useState } from "react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MotionConfig } from "motion/react";
import { useWorkspaceStore } from "@/stores/workspace-store";
import { SearchDialog } from "@/components/overlays/search-dialog";
import { SettingsDialog } from "@/components/overlays/settings-dialog";

export function AppProviders({ children }: { children: React.ReactNode }) {
  const [queryClient] = useState(
    () =>
      new QueryClient({
        defaultOptions: {
          queries: {
            staleTime: 30_000,
            retry: 1,
            refetchOnWindowFocus: false,
          },
        },
      })
  );

  const setSearchOpen = useWorkspaceStore((s) => s.setSearchOpen);
  const searchOpen = useWorkspaceStore((s) => s.searchOpen);
  const reducedMotionOverride = useWorkspaceStore((s) => s.reducedMotionOverride);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setSearchOpen(!searchOpen);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [searchOpen, setSearchOpen]);

  return (
    <QueryClientProvider client={queryClient}>
      <MotionConfig reducedMotion={reducedMotionOverride ? "always" : "user"}>
        {children}
        <SearchDialog />
        <SettingsDialog />
      </MotionConfig>
    </QueryClientProvider>
  );
}
