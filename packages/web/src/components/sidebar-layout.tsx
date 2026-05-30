"use client";

import {
  createContext,
  useCallback,
  useContext,
  useState,
  type FormEvent,
  type ReactNode,
} from "react";
import { useSession, signIn } from "next-auth/react";
import { useRouter } from "next/navigation";
import useSWR from "swr";
import { SessionSidebar } from "./session-sidebar";
import { GlobalCommandMenu } from "./global-command-menu";
import { useSidebar } from "@/hooks/use-sidebar";
import { useIsMobile } from "@/hooks/use-media-query";
import { useGlobalShortcuts } from "@/hooks/use-global-shortcuts";
import { SIDEBAR_SESSIONS_KEY, type SessionListResponse } from "@/lib/session-list";
import { Button } from "@/components/ui/button";
import { GitHubIcon } from "@/components/ui/icons";
import { APP_NAME } from "@/lib/site-config";
import { normalizeLocalUsername } from "@/lib/local-users";

interface SidebarContextValue {
  isOpen: boolean;
  toggle: () => void;
  open: () => void;
  close: () => void;
}

const SidebarContext = createContext<SidebarContextValue | null>(null);
const AUTH_MODE = process.env.NEXT_PUBLIC_OI_WEB_AUTH_MODE;
const IS_LOCAL_AUTH = AUTH_MODE === "local" || AUTH_MODE === "local-users";
const IS_LOCAL_USERS_AUTH = AUTH_MODE === "local-users";

export function useSidebarContext() {
  const context = useContext(SidebarContext);
  if (!context) {
    throw new Error("useSidebarContext must be used within a SidebarLayout");
  }
  return context;
}

interface SidebarLayoutProps {
  children: ReactNode;
}

export function SidebarLayout({ children }: SidebarLayoutProps) {
  const { data: session, status } = useSession();
  const router = useRouter();
  const sidebar = useSidebar();
  const isMobile = useIsMobile();
  const [isCommandMenuOpen, setIsCommandMenuOpen] = useState(false);

  const { data: sessionsResponse } = useSWR<SessionListResponse>(
    status === "authenticated" && Boolean(session) && isCommandMenuOpen
      ? SIDEBAR_SESSIONS_KEY
      : null
  );

  const handleNewSession = useCallback(() => {
    setIsCommandMenuOpen(false);
    if (isMobile) {
      sidebar.close();
    }
    router.push("/");
  }, [isMobile, router, sidebar]);

  const handleNavigate = useCallback(
    (href: string) => {
      if (isMobile) {
        sidebar.close();
      }
      router.push(href);
    },
    [isMobile, router, sidebar]
  );

  const handleOpenCommandMenu = useCallback(() => {
    setIsCommandMenuOpen((prev) => !prev);
  }, []);

  useGlobalShortcuts({
    enabled: status === "authenticated" && Boolean(session),
    onOpenCommandMenu: handleOpenCommandMenu,
    onNewSession: handleNewSession,
    onToggleSidebar: sidebar.toggle,
  });

  // Show loading state
  if (status === "loading") {
    return (
      <div className="min-h-screen flex items-center justify-center">
        <div className="animate-spin rounded-full h-6 w-6 border-2 border-current border-t-transparent text-foreground" />
      </div>
    );
  }

  // Show sign-in page if not authenticated
  if (!session) {
    return (
      <div className="min-h-screen flex flex-col items-center justify-center gap-8">
        <h1 className="text-4xl font-bold text-foreground">{APP_NAME}</h1>
        <p className="text-muted-foreground max-w-md text-center">
          Background coding agent for your team. Ship faster with AI-powered code changes.
        </p>
        {IS_LOCAL_USERS_AUTH ? (
          <LocalUsersSignInForm />
        ) : (
          <Button
            onClick={() => signIn(IS_LOCAL_AUTH ? "credentials" : "github")}
            className="gap-2 px-6 py-3"
          >
            {!IS_LOCAL_AUTH && <GitHubIcon className="w-5 h-5" />}
            {IS_LOCAL_AUTH ? "Continue locally" : "Sign in with GitHub"}
          </Button>
        )}
      </div>
    );
  }

  return (
    <SidebarContext.Provider value={sidebar}>
      <div className="flex h-dvh overflow-hidden">
        {/* Mobile: overlay backdrop */}
        {isMobile && (
          <div
            className={`fixed inset-0 z-30 bg-overlay transition-opacity duration-200 ${
              sidebar.isOpen ? "opacity-100" : "opacity-0 pointer-events-none"
            }`}
            role="presentation"
            aria-hidden="true"
            onClick={sidebar.close}
          />
        )}
        {/* Sidebar: overlay on mobile, push on desktop */}
        <div
          className={
            isMobile
              ? `fixed inset-y-0 left-0 z-40 w-72 transition-transform duration-200 ease-in-out ${
                  sidebar.isOpen ? "translate-x-0" : "-translate-x-full"
                }`
              : `transition-all duration-200 ease-in-out ${
                  sidebar.isOpen ? "w-72" : "w-0"
                } flex-shrink-0 overflow-hidden`
          }
        >
          <SessionSidebar
            onNewSession={handleNewSession}
            onToggle={sidebar.toggle}
            onSessionSelect={sidebar.close}
          />
        </div>
        <main className="flex-1 overflow-hidden">{children}</main>
      </div>
      <GlobalCommandMenu
        open={isCommandMenuOpen}
        onOpenChange={setIsCommandMenuOpen}
        onNavigate={handleNavigate}
        onNewSession={handleNewSession}
        sessions={sessionsResponse?.sessions ?? []}
      />
    </SidebarContext.Provider>
  );
}

function LocalUsersSignInForm() {
  const router = useRouter();
  const [username, setUsername] = useState("");
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [isSubmitting, setIsSubmitting] = useState(false);

  const handleSubmit = useCallback(
    async (event: FormEvent<HTMLFormElement>) => {
      event.preventDefault();
      setError(null);

      if (!normalizeLocalUsername(username)) {
        setError("Enter a username.");
        return;
      }

      setIsSubmitting(true);
      const result = await signIn("credentials", {
        username,
        name,
        email,
        redirect: false,
      }).catch(() => null);
      setIsSubmitting(false);

      if (!result || result.error) {
        setError("Could not sign in locally.");
        return;
      }

      router.refresh();
    },
    [email, name, router, username]
  );

  return (
    <form onSubmit={handleSubmit} className="w-full max-w-sm space-y-3">
      <div className="space-y-1">
        <label className="text-sm font-medium text-foreground" htmlFor="local-username">
          Username
        </label>
        <input
          id="local-username"
          value={username}
          onChange={(event) => setUsername(event.target.value)}
          autoComplete="username"
          className="w-full border border-border bg-input px-3 py-2 text-sm text-foreground focus:outline-none focus:ring-2 focus:ring-accent"
        />
      </div>
      <div className="space-y-1">
        <label className="text-sm font-medium text-foreground" htmlFor="local-display-name">
          Display name
        </label>
        <input
          id="local-display-name"
          value={name}
          onChange={(event) => setName(event.target.value)}
          autoComplete="name"
          className="w-full border border-border bg-input px-3 py-2 text-sm text-foreground focus:outline-none focus:ring-2 focus:ring-accent"
        />
      </div>
      <div className="space-y-1">
        <label className="text-sm font-medium text-foreground" htmlFor="local-email">
          Email
        </label>
        <input
          id="local-email"
          type="email"
          value={email}
          onChange={(event) => setEmail(event.target.value)}
          autoComplete="email"
          className="w-full border border-border bg-input px-3 py-2 text-sm text-foreground focus:outline-none focus:ring-2 focus:ring-accent"
        />
      </div>
      {error && <p className="text-sm text-destructive">{error}</p>}
      <Button type="submit" disabled={isSubmitting} className="w-full px-6 py-3">
        {isSubmitting ? "Signing in..." : "Continue locally"}
      </Button>
    </form>
  );
}
