<script setup lang="ts">
import { ref } from "vue";
import SiteLogo from "@/components/SiteLogo.vue";
import { useAuthStore } from "@/stores/auth";

const auth = useAuthStore();
const token = ref("");
const reveal = ref(false);

async function submit() {
  if (auth.busy) return;
  const ok = await auth.login(token.value);
  if (ok) token.value = "";
}
</script>

<template>
  <div class="auth-backdrop" role="dialog" aria-modal="true" aria-labelledby="auth-gate-title">
    <form class="auth-card" novalidate @submit.prevent="submit">
      <div class="auth-header">
        <SiteLogo />
        <div>
          <div class="auth-eyebrow">PROTECTED INSTANCE</div>
          <h1 id="auth-gate-title" class="auth-title">Sign in to Vigil</h1>
        </div>
      </div>

      <p class="auth-copy">
        Enter the public API token configured in Settings to unlock live metrics,
        service checks and history. Your token is stored only in an
        <code>HttpOnly</code> session cookie.
      </p>

      <label class="auth-label" for="vigil-api-token">API Token</label>
      <div class="auth-input-row">
        <input
          id="vigil-api-token"
          v-model="token"
          :type="reveal ? 'text' : 'password'"
          class="auth-input"
          placeholder="Paste API token"
          autocomplete="current-password"
          spellcheck="false"
          autofocus
          :disabled="auth.busy"
        />
        <button
          type="button"
          class="auth-reveal"
          :title="reveal ? 'Hide token' : 'Show token'"
          :aria-label="reveal ? 'Hide token' : 'Show token'"
          @click="reveal = !reveal"
        >
          <font-awesome-icon :icon="reveal ? 'fa-solid fa-eye-slash' : 'fa-solid fa-eye'" />
        </button>
      </div>

      <div v-if="auth.error" class="auth-error" role="alert">
        <font-awesome-icon icon="fa-solid fa-circle-exclamation" />
        <span>{{ auth.error }}</span>
      </div>

      <button type="submit" class="auth-submit" :disabled="auth.busy || !token.trim()">
        <font-awesome-icon icon="fa-solid fa-lock" />
        <span>{{ auth.busy ? "Verifying..." : "Unlock dashboard" }}</span>
      </button>
    </form>
  </div>
</template>

<style scoped>
.auth-backdrop {
  position: fixed;
  inset: 0;
  z-index: 1050;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 1.25rem;
  background: color-mix(in srgb, var(--bg-page) 86%, transparent);
  backdrop-filter: blur(8px);
}

.auth-card {
  width: 100%;
  max-width: 400px;
  padding: 1.5rem;
  border-radius: 12px;
  background: var(--bg-surface);
  border: 1px solid var(--border-default);
  box-shadow: 0 20px 50px rgba(0, 0, 0, 0.35);
  color: var(--text-primary);
}

.auth-header {
  display: flex;
  align-items: center;
  gap: 0.85rem;
  margin-bottom: 1rem;
}

.auth-eyebrow {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  font-weight: 700;
  letter-spacing: 0.14em;
  color: var(--text-dim);
}

.auth-title {
  margin: 0.1rem 0 0;
  font-size: var(--fs-heading);
  font-weight: 600;
  color: var(--text-primary);
}

.auth-copy {
  margin: 0 0 1rem;
  font-size: var(--fs-caption);
  line-height: 1.5;
  color: var(--text-muted);
}

.auth-copy code {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 0.92em;
  color: var(--text-secondary);
}

.auth-label {
  display: block;
  margin-bottom: 0.35rem;
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  font-weight: 700;
  letter-spacing: 0.12em;
  text-transform: uppercase;
  color: var(--text-muted);
}

.auth-input-row {
  display: flex;
  gap: 0.4rem;
}

.auth-input {
  flex: 1 1 auto;
  min-width: 0;
  padding: 0.55rem 0.75rem;
  border-radius: 8px;
  border: 1px solid var(--border-default);
  background: var(--bg-input);
  color: var(--text-primary);
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-body);
}

.auth-input:focus {
  outline: none;
  border-color: var(--accent);
}

.auth-reveal {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 38px;
  border-radius: 8px;
  border: 1px solid var(--border-default);
  background: var(--bg-elevated);
  color: var(--text-muted);
  cursor: pointer;
}

.auth-reveal:hover {
  color: var(--text-primary);
  border-color: var(--accent);
}

.auth-error {
  display: flex;
  align-items: center;
  gap: 0.45rem;
  margin-top: 0.65rem;
  font-size: var(--fs-caption);
  color: var(--status-crit);
}

.auth-submit {
  width: 100%;
  margin-top: 1rem;
  padding: 0.6rem 1rem;
  border: none;
  border-radius: 8px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 0.5rem;
  font-size: var(--fs-body);
  font-weight: 600;
  background: var(--accent);
  color: var(--accent-on);
  cursor: pointer;
  transition: opacity 0.15s ease;
}

.auth-submit:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}
</style>
