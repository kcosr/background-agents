"use client";

import { useCallback, useMemo, useState, type FormEvent } from "react";
import { useSession } from "next-auth/react";
import type { ParticipantRole } from "@open-inspect/shared";
import { Button } from "@/components/ui/button";
import { PlusIcon } from "@/components/ui/icons";
import { useSessionParticipants, type ParticipantsResponse } from "@/lib/participants";
import {
  buildLocalUserIdentity,
  localUserIdFromUsername,
  normalizeLocalUsername,
} from "@/lib/local-users";

const IS_LOCAL_USERS_AUTH = process.env.NEXT_PUBLIC_OI_WEB_AUTH_MODE === "local-users";

export function ParticipantAccessSection({ sessionId }: { sessionId: string }) {
  const { data: authSession } = useSession();
  const { data, error, mutate, isLoading } = useSessionParticipants(sessionId);
  const participants = data?.participants ?? [];
  const currentUserId = authSession?.user?.id;
  const canManage = useMemo(
    () =>
      Boolean(
        currentUserId &&
        participants.some(
          (participant) => participant.userId === currentUserId && participant.role === "owner"
        )
      ),
    [currentUserId, participants]
  );

  if (error) {
    return <p className="text-sm text-destructive">Session access unavailable.</p>;
  }

  return (
    <div className="space-y-3">
      <div className="flex items-center justify-between">
        <h3 className="text-sm font-medium text-foreground">Session access</h3>
        {isLoading && <span className="text-xs text-muted-foreground">Loading...</span>}
      </div>
      {participants.length > 0 && <ParticipantRoster participants={participants} />}
      {IS_LOCAL_USERS_AUTH && canManage && (
        <AddLocalParticipantForm sessionId={sessionId} onAdded={mutate} />
      )}
    </div>
  );
}

function ParticipantRoster({
  participants,
}: {
  participants: ParticipantsResponse["participants"];
}) {
  return (
    <div className="space-y-2">
      {participants.map((participant) => {
        const name = participant.scmName || participant.scmLogin || participant.userId;
        return (
          <div key={participant.id} className="flex items-center justify-between gap-3">
            <div className="min-w-0 flex items-center gap-2">
              {participant.avatarUrl ? (
                <img
                  src={participant.avatarUrl}
                  alt={name}
                  className="h-6 w-6 rounded-full object-cover"
                />
              ) : (
                <div className="h-6 w-6 rounded-full bg-card flex items-center justify-center text-xs font-medium text-foreground">
                  {name.charAt(0).toUpperCase()}
                </div>
              )}
              <div className="min-w-0">
                <p className="truncate text-sm text-foreground">{name}</p>
                <p className="truncate text-xs text-muted-foreground">{participant.userId}</p>
              </div>
            </div>
            <span className="shrink-0 rounded-sm border border-border-muted px-1.5 py-0.5 text-xs text-muted-foreground">
              {participant.role}
            </span>
          </div>
        );
      })}
    </div>
  );
}

function AddLocalParticipantForm({
  sessionId,
  onAdded,
}: {
  sessionId: string;
  onAdded: () => Promise<ParticipantsResponse | undefined>;
}) {
  const [username, setUsername] = useState("");
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<Exclude<ParticipantRole, "owner">>("member");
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

      const identity = buildLocalUserIdentity({ username, name, email });
      setIsSubmitting(true);
      let response: Response;
      try {
        response = await fetch(`/api/sessions/${sessionId}/participants`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            userId: localUserIdFromUsername(username),
            scmUserId: identity.id,
            scmLogin: identity.login,
            scmName: identity.name,
            scmEmail: identity.email,
            role,
          }),
        });
      } catch {
        setIsSubmitting(false);
        setError("Could not add participant.");
        return;
      }

      setIsSubmitting(false);
      if (!response.ok) {
        setError("Could not add participant.");
        return;
      }

      setUsername("");
      setName("");
      setEmail("");
      setRole("member");
      await onAdded();
    },
    [email, name, onAdded, role, sessionId, username]
  );

  return (
    <form onSubmit={handleSubmit} className="space-y-2 border-t border-border-muted pt-3">
      <input
        value={username}
        onChange={(event) => setUsername(event.target.value)}
        placeholder="Username"
        className="w-full border border-border bg-input px-2 py-1.5 text-sm text-foreground focus:outline-none focus:ring-2 focus:ring-accent"
      />
      <input
        value={name}
        onChange={(event) => setName(event.target.value)}
        placeholder="Display name"
        className="w-full border border-border bg-input px-2 py-1.5 text-sm text-foreground focus:outline-none focus:ring-2 focus:ring-accent"
      />
      <input
        type="email"
        value={email}
        onChange={(event) => setEmail(event.target.value)}
        placeholder="Email"
        className="w-full border border-border bg-input px-2 py-1.5 text-sm text-foreground focus:outline-none focus:ring-2 focus:ring-accent"
      />
      <div className="flex gap-2">
        <select
          value={role}
          onChange={(event) => setRole(event.target.value as Exclude<ParticipantRole, "owner">)}
          className="min-w-0 flex-1 border border-border bg-input px-2 py-1.5 text-sm text-foreground focus:outline-none focus:ring-2 focus:ring-accent"
        >
          <option value="member">Member</option>
          <option value="viewer">Viewer</option>
        </select>
        <Button type="submit" disabled={isSubmitting} className="gap-1.5 px-3 py-1.5">
          <PlusIcon className="h-4 w-4" />
          Add
        </Button>
      </div>
      {error && <p className="text-sm text-destructive">{error}</p>}
    </form>
  );
}
