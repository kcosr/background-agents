import useSWR from "swr";
import type { ParticipantRole } from "@open-inspect/shared";

export type ParticipantRecord = {
  id: string;
  userId: string;
  scmUserId: string | null;
  scmLogin: string | null;
  scmName: string | null;
  scmEmail: string | null;
  avatarUrl: string | null;
  role: ParticipantRole;
  joinedAt: number;
};

export type ParticipantsResponse = {
  participants: ParticipantRecord[];
};

async function fetchParticipants(url: string): Promise<ParticipantsResponse> {
  const response = await fetch(url);
  if (!response.ok) {
    throw new Error("Failed to load participants");
  }
  return response.json();
}

export function useSessionParticipants(sessionId: string | null | undefined) {
  return useSWR<ParticipantsResponse>(
    sessionId ? `/api/sessions/${sessionId}/participants` : null,
    fetchParticipants
  );
}
