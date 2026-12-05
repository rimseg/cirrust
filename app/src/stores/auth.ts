import { defineStore } from "pinia";
import { ref } from "vue";
import { auth, desktop } from "../api";
import type { Account, LoginFlowInit, ServerKind } from "../api/types";

export const useAuthStore = defineStore("auth", () => {
  /** The account currently being browsed (Files/Overview/Trash). */
  const account = ref<Account | null>(null);
  /** All connected accounts. */
  const accounts = ref<Account[]>([]);
  const status = ref<"idle" | "waiting" | "polling">("idle");
  const error = ref<string | null>(null);
  /** The Login Flow page, kept so it can be copied if the browser doesn't open. */
  const loginUrl = ref<string | null>(null);

  let pollTimer: number | null = null;

  function stopPolling() {
    if (pollTimer !== null) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
    status.value = "idle";
    loginUrl.value = null;
  }

  /** Load accounts + active account restored by the backend at startup. */
  async function refresh() {
    try {
      accounts.value = await auth.listAccounts();
      account.value = await auth.activeAccount();
    } catch {
      accounts.value = [];
      account.value = null;
    }
  }

  /** Begin Nextcloud Login Flow v2: open the browser and poll until approval. */
  async function login(serverUrl: string) {
    error.value = null;
    stopPolling();
    let init: LoginFlowInit;
    try {
      init = await auth.startLogin(serverUrl);
    } catch (e) {
      error.value = errMessage(e);
      return;
    }
    const { loginUrl: url, pollEndpoint, pollToken } = init;
    loginUrl.value = url;
    status.value = "polling";

    pollTimer = window.setInterval(async () => {
      try {
        const acc = await auth.pollLogin(pollEndpoint, pollToken);
        if (acc) {
          stopPolling();
          await refresh();
        }
      } catch (e) {
        error.value = errMessage(e);
        stopPolling();
      }
    }, 2000);

    // Polling already runs, so the login still completes if the user opens
    // the copied link themselves.
    try {
      await desktop.openInBrowser(url);
    } catch (e) {
      if (loginUrl.value === url) {
        error.value = `Couldn't open your browser (${errMessage(e)}). Copy the link and open it yourself.`;
      }
    }
  }

  /**
   * Connect a Nextcloud or ownCloud account with an app password. Resolves to
   * whether it connected; when it didn't, the reason is in `error`.
   */
  async function addManual(
    serverUrl: string,
    username: string,
    password: string,
    kind: ServerKind,
  ): Promise<boolean> {
    error.value = null;
    try {
      await auth.addManual(serverUrl, username, password, kind);
    } catch (e) {
      error.value = errMessage(e);
      return false;
    }
    await refresh();
    return true;
  }

  async function setActive(accountId: string) {
    await auth.setActiveAccount(accountId);
    await refresh();
  }

  async function removeAccount(accountId: string) {
    await auth.removeAccount(accountId);
    await refresh();
  }

  /** Top-bar account menu "Disconnect": drops the account currently browsed. */
  async function logout() {
    if (account.value) await removeAccount(account.value.id);
  }

  return {
    account,
    accounts,
    status,
    error,
    loginUrl,
    refresh,
    login,
    addManual,
    setActive,
    removeAccount,
    logout,
    stopPolling,
  };
});

function errMessage(e: unknown): string {
  if (e && typeof e === "object" && "message" in e) {
    return String((e as { message: unknown }).message);
  }
  return String(e);
}
