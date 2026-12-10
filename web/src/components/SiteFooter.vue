<script setup lang="ts">
import { config } from "@/config";
</script>

<template>
  <footer id="site-footer" class="site-footer">
    <div class="container-fluid py-3 footer-inner">
      <span class="footer-text">
        Powered by
        <a class="footer-link" href="https://versyx.digital/vigil/">{{
          config.app.name
        }}</a>
        <span class="footer-sep d-none">·</span>
        <span class="footer-attr d-none">
          <a class="footer-link" href="https://github.com/versyxdigital/vigil">
            Source on GitHub
          </a>
        </span>
      </span>
      <span class="footer-meta">
        <span class="footer-pill mono">v{{ config.app.version }}</span>
        <span v-if="config.app.deployment.region" class="footer-pill mono">{{
          config.app.deployment.region
        }}</span>
        <span v-if="config.app.deployment.instance" class="footer-pill mono">{{
          config.app.deployment.instance
        }}</span>
      </span>
    </div>
  </footer>
</template>

<style scoped>
.site-footer {
  background: var(--bg-surface);
  color: var(--text-secondary);
  position: relative;
  overflow: hidden;
  border-top: 1px solid var(--border-default);
}
.footer-inner {
  position: relative;
  z-index: 1;
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 0.5rem;
}

.footer-text {
  font-size: var(--fs-caption);
  color: var(--text-muted);
  display: inline-flex;
  align-items: center;
  gap: 0.45rem;
  flex-wrap: wrap;
}
.footer-link {
  color: var(--accent-ink);
  text-decoration: none;
  font-weight: 600;
  transition: color 0.15s ease;
}
.footer-link:hover {
  color: var(--accent-ink);
  text-decoration: underline;
}
.footer-sep {
  color: var(--border-default);
  font-weight: 700;
}
.footer-attr { color: var(--text-muted); }

.footer-meta {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
  flex-wrap: wrap;
}

.footer-pill {
  display: inline-flex;
  align-items: center;
  padding: 0.18rem 0.55rem;
  border-radius: 4px;
  background: var(--bg-elevated);
  border: 1px solid var(--border-default);
  color: var(--text-muted);
  font-size: var(--fs-micro);
  font-weight: 600;
  letter-spacing: 0.06em;
  white-space: nowrap;
}
.footer-pill.mono {
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-feature-settings: "tnum";
  font-variant-numeric: tabular-nums;
}

/* Mobile: stack neatly, center align so it doesn't look ragged */
@media (max-width: 575.98px) {
  .footer-inner {
    flex-direction: column;
    align-items: center;
    text-align: center;
    gap: 0.65rem;
  }
  .footer-text { justify-content: center; }
  .footer-meta { justify-content: center; }
  .footer-pill { padding: 0.15rem 0.45rem; }
}
</style>
