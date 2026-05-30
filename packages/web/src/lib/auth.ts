import type { NextAuthOptions, Profile } from "next-auth";
import CredentialsProvider from "next-auth/providers/credentials";
import GitHubProvider from "next-auth/providers/github";
import type { GithubEmail, GithubProfile } from "next-auth/providers/github";
import { checkAccessAllowed, parseAllowlist, parseBooleanEnv } from "./access-control";
import { buildLocalUserIdentity } from "./local-users";

const LOCAL_CREDENTIALS_AUTH_MODE = process.env.OI_WEB_AUTH_MODE === "local";
const LOCAL_USERS_AUTH_MODE = process.env.OI_WEB_AUTH_MODE === "local-users";
const LOCAL_AUTH_MODE = LOCAL_CREDENTIALS_AUTH_MODE || LOCAL_USERS_AUTH_MODE;
const LOCAL_AUTH_PROVIDER_ID = "credentials";
const LOCAL_USER_ID = process.env.OI_LOCAL_USER_ID || "local-user";
const LOCAL_USER_NAME = process.env.OI_LOCAL_USER_NAME || "Local user";
const LOCAL_USER_EMAIL = process.env.OI_LOCAL_USER_EMAIL || "local@example.test";

export async function getVerifiedPrimaryGitHubEmail(
  accessToken: string | undefined
): Promise<string | null> {
  if (!accessToken) return null;

  const response = await fetch("https://api.github.com/user/emails", {
    headers: {
      Authorization: `Bearer ${accessToken}`,
      Accept: "application/vnd.github+json",
    },
  });

  if (!response.ok) return null;

  const emails = (await response.json()) as GithubEmail[];
  return emails.find((email) => email.primary && email.verified)?.email ?? null;
}

// Extend NextAuth types to include SCM-style user info.
declare module "next-auth" {
  interface Session {
    user: {
      id?: string;
      login?: string;
      name?: string | null;
      email?: string | null;
      image?: string | null;
    };
  }
}

declare module "next-auth/jwt" {
  interface JWT {
    accessToken?: string;
    refreshToken?: string;
    accessTokenExpiresAt?: number; // Unix timestamp in milliseconds
    githubUserId?: string;
    githubLogin?: string;
  }
}

export const authOptions: NextAuthOptions = {
  debug: process.env.NODE_ENV === "development" || process.env.NEXTAUTH_DEBUG === "true",
  providers: LOCAL_AUTH_MODE
    ? [
        CredentialsProvider({
          name: "Local",
          credentials: LOCAL_USERS_AUTH_MODE
            ? {
                username: { label: "Username", type: "text" },
                name: { label: "Display name", type: "text" },
                email: { label: "Email", type: "email" },
              }
            : {},
          async authorize(credentials) {
            if (LOCAL_USERS_AUTH_MODE) {
              try {
                const identity = buildLocalUserIdentity({
                  username: credentials?.username ?? "",
                  name: credentials?.name,
                  email: credentials?.email,
                });
                return {
                  id: identity.id,
                  name: identity.name,
                  email: identity.email,
                  login: identity.login,
                };
              } catch {
                return null;
              }
            }

            return {
              id: LOCAL_USER_ID,
              name: LOCAL_USER_NAME,
              email: LOCAL_USER_EMAIL,
              login: LOCAL_USER_ID,
            };
          },
        }),
      ]
    : [
        GitHubProvider<GithubProfile>({
          clientId: process.env.GITHUB_CLIENT_ID!,
          clientSecret: process.env.GITHUB_CLIENT_SECRET!,
          authorization: {
            params: {
              scope: "read:user user:email repo",
            },
          },
          userinfo: {
            url: "https://api.github.com/user",
            async request({ client, tokens }) {
              const profile = (await client.userinfo(tokens.access_token!)) as GithubProfile;
              profile.email = await getVerifiedPrimaryGitHubEmail(tokens.access_token);
              return profile as unknown as Profile;
            },
          },
        }),
      ],
  callbacks: {
    async signIn({ account, profile, user }) {
      if (account?.provider === LOCAL_AUTH_PROVIDER_ID) {
        return true;
      }

      const config = {
        allowedDomains: parseAllowlist(process.env.ALLOWED_EMAIL_DOMAINS),
        allowedUsers: parseAllowlist(process.env.ALLOWED_USERS),
        unsafeAllowAllUsers: parseBooleanEnv(process.env.UNSAFE_ALLOW_ALL_USERS),
      };

      const githubProfile = profile as { login?: string };
      const isAllowed = checkAccessAllowed(config, {
        githubUsername: githubProfile.login,
        email: user.email ?? undefined,
      });

      if (!isAllowed) {
        return false;
      }
      return true;
    },
    async jwt({ token, account, profile, user }) {
      if (account?.provider === LOCAL_AUTH_PROVIDER_ID) {
        token.githubUserId = user?.id ?? LOCAL_USER_ID;
        token.githubLogin =
          (user as { login?: string } | undefined)?.login ?? user?.id ?? LOCAL_USER_ID;
        return token;
      }

      if (account) {
        token.accessToken = account.access_token;
        token.refreshToken = account.refresh_token as string | undefined;
        // expires_at is in seconds, convert to milliseconds (only set if provided)
        token.accessTokenExpiresAt = account.expires_at ? account.expires_at * 1000 : undefined;
      }
      if (profile) {
        // GitHub profile includes id (numeric) and login (username)
        const githubProfile = profile as { id?: number; login?: string };
        if (githubProfile.id) {
          token.githubUserId = githubProfile.id.toString();
        }
        if (githubProfile.login) {
          token.githubLogin = githubProfile.login;
        }
      }
      return token;
    },
    async session({ session, token }) {
      if (session.user) {
        session.user.id = token.githubUserId;
        session.user.login = token.githubLogin;
      }
      return session;
    },
  },
  pages: {
    error: "/access-denied",
  },
};
