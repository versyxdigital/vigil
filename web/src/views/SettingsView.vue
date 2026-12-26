<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from "vue";
import { useControlStore } from "@/stores/control";
import { useTempUnitStore } from "@/stores/tempUnit";
import { useDocumentTitle } from "@/composables/useDocumentTitle";
import SectionHeader from "@/components/SectionHeader.vue";
import type {
  AlertRuleKey,
  AlertRules,
  AlertSettings,
  Probe,
  Settings,
  TempThresholds,
} from "@/interfaces/Control";
import type { UsageMetric, WarningThresholds } from "@/utilities/usage";
import { normaliseExpectedStatus, validateExpectedStatus } from "@/utilities/probe-status";

useDocumentTitle("Settings");

const control = useControlStore();
const tempUnit = useTempUnitStore();

/** How often the status and the log are asked for, in milliseconds. */
const POLL_MS = 2000;

/** The names for "this computer only"; the first is the collector's default. */
const LOOPBACK = ["localhost", "127.0.0.1", "::1"];
const EVERYWHERE = "0.0.0.0";
const LOG_LEVELS = ["DEBUG", "INFO", "WARNING", "ERROR"];
const WEBHOOK_FORMATS = [
  { id: "auto", label: "Auto" },
  { id: "generic", label: "Generic JSON" },
  { id: "ntfy", label: "ntfy" },
  { id: "discord", label: "Discord" },
  { id: "slack", label: "Slack" },
] as const;

const DEFAULT_USAGE_THRESHOLDS: Record<UsageMetric, WarningThresholds> = {
  cpu: { warning: 80, critical: 95 },
  gpu: { warning: 85, critical: 95 },
  memory: { warning: 80, critical: 95 },
  disk: { warning: 80, critical: 95 },
};
const DEFAULT_TEMP_THRESHOLDS: TempThresholds = {
  cpu: { warning: 75, critical: 90 },
  gpu: { warning: 80, critical: 92 },
  disk: { warning: 55, critical: 65 },
};
const DEFAULT_ALERT_RULES: AlertRules = {
  cpu: true,
  cpu_temp: true,
  gpu: true,
  gpu_temp: true,
  memory: true,
  swap: true,
  disk: true,
  disk_temp: true,
  disk_growth: true,
  battery: true,
  pressure: true,
  net_errors: true,
  probe: true,
  probe_slow: true,
  probe_tls: true,
};

const ALERT_RULE_GROUPS: ReadonlyArray<{
  title: string;
  rules: ReadonlyArray<{ key: AlertRuleKey; label: string }>;
}> = [
  {
    title: "Utilisation",
    rules: [
      { key: "cpu", label: "CPU usage" },
      { key: "gpu", label: "GPU usage" },
      { key: "memory", label: "Memory" },
      { key: "disk", label: "Disk space" },
    ],
  },
  {
    title: "Temperatures",
    rules: [
      { key: "cpu_temp", label: "CPU temp" },
      { key: "gpu_temp", label: "GPU temp" },
      { key: "disk_temp", label: "Drive temp" },
    ],
  },
  {
    title: "System & network",
    rules: [
      { key: "swap", label: "Swap usage" },
      { key: "battery", label: "Low battery" },
      { key: "pressure", label: "Stall pressure" },
      { key: "net_errors", label: "Net errors" },
      { key: "disk_growth", label: "Disk growth" },
    ],
  },
  {
    title: "Service checks",
    rules: [
      { key: "probe", label: "Outages" },
      { key: "probe_slow", label: "Slow checks" },
      { key: "probe_tls", label: "TLS expiry" },
    ],
  },
];

const ALERT_RULE_KEYS = Object.keys(DEFAULT_ALERT_RULES) as AlertRuleKey[];
const MAX_WEBHOOK_AUTH_LEN = 1024;

interface AlertsFormState {
  enabled: boolean;
  desktop_notifications: boolean;
  sustain_seconds: number;
  cooldown_seconds: number;
  webhook_url: string;
  webhook_format: string;
  webhook_authorization: string;
  rules: AlertRules;
}

const DEFAULT_ALERTS: AlertsFormState = {
  enabled: true,
  desktop_notifications: true,
  sustain_seconds: 10,
  cooldown_seconds: 300,
  webhook_url: "",
  webhook_format: "auto",
  webhook_authorization: "",
  rules: { ...DEFAULT_ALERT_RULES },
};

type Section =
  | "server"
  | "auth"
  | "connections"
  | "logs"
  | "checks"
  | "thresholds"
  | "alerts"
  | "about"
  | "updates";
type Note = { kind: "ok" | "error"; text: string };

const notes = reactive<Partial<Record<Section, Note>>>({});
const busy = reactive<Partial<Record<Section, boolean>>>({});
const noteTimers: Partial<Record<Section, number>> = {};

/** Vigil stopped answering: it was closed, or is on its way out. */
const lost = ref(false);
const ready = ref(false);

function say(section: Section, kind: Note["kind"], text: string) {
  window.clearTimeout(noteTimers[section]);
  notes[section] = { kind, text };
  if (kind === "ok") {
    noteTimers[section] = window.setTimeout(() => delete notes[section], 4000);
  }
}

/** Runs one change for a section, showing how it went beside its button. */
async function run(section: Section, done: string, work: () => Promise<unknown>) {
  if (busy[section]) return;
  busy[section] = true;
  try {
    await work();
    if (done) say(section, "ok", done);
    else delete notes[section];
  } catch (error) {
    say(section, "error", error instanceof Error ? error.message : String(error));
  } finally {
    busy[section] = false;
  }
}

/* ---------- Server ---------- */

const status = computed(() => control.status);
const serving = computed(() => !!status.value?.serving);

const serverForm = reactive({
  scope: <"local" | "network" | "custom">"local",
  custom: "",
  port: 4500,
});

function scopeOf(address: string) {
  if (LOOPBACK.includes(address)) return "local";
  if (address === EVERYWHERE) return "network";
  return "custom";
}

function fillServerForm() {
  if (!status.value) return;
  serverForm.scope = scopeOf(status.value.address);
  serverForm.custom = serverForm.scope === "custom" ? status.value.address : "";
  serverForm.port = status.value.port;
}

const formAddress = computed(() => {
  if (serverForm.scope === "local") {
    // Whichever loopback name is already in use stays as it is.
    const current = status.value?.address ?? "";
    return LOOPBACK.includes(current) ? current : LOOPBACK[0];
  }
  if (serverForm.scope === "network") return EVERYWHERE;
  return serverForm.custom.trim();
});

const portValid = computed(
  () =>
    Number.isInteger(serverForm.port) && serverForm.port >= 1 && serverForm.port <= 65535,
);

const serverChanges = computed<Partial<Settings>>(() => {
  const changes: Partial<Settings> = {};
  if (!status.value) return changes;
  if (formAddress.value !== status.value.address) changes.address = formAddress.value;
  if (serverForm.port !== status.value.port) changes.port_number = serverForm.port;
  return changes;
});
const serverDirty = computed(() => Object.keys(serverChanges.value).length > 0);
const serverSavable = computed(
  () => serverDirty.value && portValid.value && formAddress.value !== "",
);

/** A start-up flag is deciding the address or port, not the settings file. */
const fromCommandLine = computed(() => {
  const s = status.value;
  if (!s) return "";
  const flags = [
    s.address_from_cli ? `--address ${s.address}` : "",
    s.port_from_cli ? `--port ${s.port}` : "",
  ].filter(Boolean);
  return flags.join(" and ");
});

function saveServer() {
  const moving = serving.value;
  return run(
    "server",
    moving ? "Saved. Vigil is now serving on the new address." : "Saved.",
    async () => {
      await control.save(serverChanges.value);
      fillServerForm();
    },
  );
}

function serverAction(action: "start" | "stop" | "restart") {
  const done = { start: "Serving again.", stop: "Stopped serving.", restart: "Restarted." };
  return run("server", done[action], () => control.server(action));
}

function openInBrowser() {
  return run("server", "", () => control.open("browser"));
}

/* ---------- Public API token ---------- */

const MAX_API_TOKEN_LEN = 256;
const authForm = reactive({ token: "", reveal: false });

function fillAuthForm() {
  authForm.token = control.settings?.api_token ?? "";
}

const apiTokenSet = computed(() => (control.settings?.api_token ?? "").length > 0);

const authChanges = computed<Partial<Settings>>(() => {
  const saved = control.settings?.api_token ?? "";
  const trimmed = authForm.token.trim();
  return trimmed !== saved ? { api_token: trimmed } : {};
});

const authProblem = computed(() => {
  const trimmed = authForm.token.trim();
  if (trimmed.length > MAX_API_TOKEN_LEN) {
    return "The API token can't be longer than 256 characters.";
  }
  // RFC 6265 cookie-octet: printable ASCII 0x21..=0x7E excluding ", comma, ;, \.
  if (trimmed.length > 0 && !/^[\x21\x23-\x2B\x2D-\x3A\x3C-\x5B\x5D-\x7E]+$/.test(trimmed)) {
    return "Use printable ASCII without spaces, quotes, commas, semicolons or backslashes.";
  }
  return "";
});

const authDirty = computed(() => Object.keys(authChanges.value).length > 0);

function generateApiToken() {
  const bytes = new Uint8Array(24);
  crypto.getRandomValues(bytes);
  const chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
  let out = "";
  for (const b of bytes) out += chars[b % chars.length];
  authForm.token = out;
  authForm.reveal = true;
}

function saveAuth() {
  const cleared = (authChanges.value.api_token ?? "") === "";
  return run(
    "auth",
    cleared ? "Token cleared. Public endpoints are now open." : "Token saved and active.",
    async () => {
      await control.save(authChanges.value);
      fillAuthForm();
    },
  );
}

function clearAuth() {
  return run("auth", "Token cleared. Public endpoints are now open.", async () => {
    await control.save({ api_token: "" });
    fillAuthForm();
  });
}

/* ---------- Connections ---------- */

const connectionsForm = reactive({ max: 100, interval: 1 });

function fillConnectionsForm() {
  if (!control.settings) return;
  connectionsForm.max = control.settings.max_ws_connections;
  connectionsForm.interval = control.settings.ws_push_interval;
}

const connectionsChanges = computed<Partial<Settings>>(() => {
  const changes: Partial<Settings> = {};
  const saved = control.settings;
  if (!saved) return changes;
  if (connectionsForm.max !== saved.max_ws_connections)
    changes.max_ws_connections = connectionsForm.max;
  if (connectionsForm.interval !== saved.ws_push_interval)
    changes.ws_push_interval = connectionsForm.interval;
  return changes;
});
const connectionsValid = computed(
  () =>
    Number.isInteger(connectionsForm.max) &&
    connectionsForm.max >= 0 &&
    connectionsForm.max <= 10000 &&
    typeof connectionsForm.interval === "number" &&
    connectionsForm.interval >= 0.1 &&
    connectionsForm.interval <= 3600,
);
const connectionsSavable = computed(
  () => Object.keys(connectionsChanges.value).length > 0 && connectionsValid.value,
);

const usage = computed(() => {
  const c = status.value?.connections;
  if (!c || c.max === 0) return 0;
  return Math.min(100, Math.round((c.active / c.max) * 100));
});

function saveConnections() {
  return run("connections", "Saved.", async () => {
    await control.save(connectionsChanges.value);
    fillConnectionsForm();
  });
}

/* ---------- Logs ---------- */

const follow = ref(true);
const filter = ref("");
const logBox = ref<HTMLElement | null>(null);
/** How close to the bottom of the log counts as following it. */
const FOLLOW_EDGE_PX = 8;

/** Normalises the saved log level to one of ``LOG_LEVELS`` (``WARN`` -> ``WARNING``). */
const shownLogLevel = computed(() => {
  const raw = (control.settings?.log_level ?? "INFO").trim().toUpperCase();
  return raw === "WARN" ? "WARNING" : raw;
});

const shownLogs = computed(() => {
  const needle = filter.value.trim().toLowerCase();
  if (!needle) return control.logs;
  return control.logs.filter((line) => line.text.toLowerCase().includes(needle));
});

function levelOf(text: string) {
  const match = /\b(ERROR|WARN|INFO|DEBUG|TRACE)\b/.exec(text.slice(0, 48));
  return match ? match[1].toLowerCase() : "info";
}

function scrollToEnd() {
  const box = logBox.value;
  if (box) box.scrollTop = box.scrollHeight;
}

function onLogScroll() {
  const box = logBox.value;
  if (!box) return;
  const atBottom = box.scrollHeight - box.scrollTop - box.clientHeight <= FOLLOW_EDGE_PX;
  if (follow.value !== atBottom) follow.value = atBottom;
}

watch(
  () => [shownLogs.value.length, control.newestLog, follow.value],
  () => {
    if (follow.value) nextTick(scrollToEnd);
  },
);

function setLogging(changes: Partial<Settings>) {
  return run("logs", "Saved.", () => control.save(changes));
}

function openLogs() {
  return run("logs", "", () => control.open("logs"));
}

/* ---------- Service checks ---------- */

type ProbeRow = {
  id: number;
  name: string;
  url: string;
  expected_status: string;
};
let nextProbeId = 1;
const probeRow = (probe: Probe): ProbeRow => ({
  name: probe.name,
  url: probe.url,
  expected_status: probe.expected_status ?? "",
  id: nextProbeId++,
});

const checksForm = reactive({ probes: <ProbeRow[]>[], timeout: 5 });

function isTcpProbe(url: string): boolean {
  return /^tcp:\/\//i.test(url.trim());
}

function normalisedProbe(probe: Pick<Probe, "name" | "url" | "expected_status">): Probe {
  const out: Probe = { name: probe.name.trim(), url: probe.url.trim() };
  const expected = normaliseExpectedStatus(probe.expected_status);
  if (expected) out.expected_status = expected;
  return out;
}

function expectedStatusProblem(probe: ProbeRow): string {
  const expected = normaliseExpectedStatus(probe.expected_status);
  if (!expected) return "";
  if (isTcpProbe(probe.url)) {
    return "Expected status codes only apply to http:// and https:// checks.";
  }
  return validateExpectedStatus(expected);
}

function fillChecksForm() {
  if (!control.settings) return;
  checksForm.probes = control.settings.probes.map(probeRow);
  checksForm.timeout = control.settings.probe_timeout;
}

const checksChanges = computed<Partial<Settings>>(() => {
  const changes: Partial<Settings> = {};
  const saved = control.settings;
  if (!saved) return changes;
  const probes = checksForm.probes.map(normalisedProbe);
  const savedProbes = saved.probes.map(normalisedProbe);
  if (JSON.stringify(probes) !== JSON.stringify(savedProbes)) changes.probes = probes;
  if (checksForm.timeout !== saved.probe_timeout) changes.probe_timeout = checksForm.timeout;
  return changes;
});
function isProbeAddress(url: string): boolean {
  const trimmed = url.trim();
  if (/^https?:\/\//i.test(trimmed)) return true;
  if (!/^tcp:\/\//i.test(trimmed)) return false;
  const rest = trimmed.slice(6);
  if (!rest || /[/?#@\s]/.test(rest)) return false;
  const v6 = /^\[([0-9a-fA-F:.]+)\]:(\d+)$/.exec(rest);
  if (v6) {
    const port = Number(v6[2]);
    return v6[1].includes(":") && Number.isInteger(port) && port >= 1 && port <= 65535;
  }
  const hostPort = /^([^:[\]]+):(\d+)$/.exec(rest);
  if (!hostPort) return false;
  const port = Number(hostPort[2]);
  return Number.isInteger(port) && port >= 1 && port <= 65535;
}

const checksProblem = computed(() => {
  for (const probe of checksForm.probes) {
    if (!probe.name.trim()) return "Every check needs a name.";
    if (!isProbeAddress(probe.url))
      return "Every address must start with http://, https:// or tcp://host:port.";
    const expectedErr = expectedStatusProblem(probe);
    if (expectedErr) return expectedErr;
  }
  if (!(checksForm.timeout >= 0.1 && checksForm.timeout <= 120))
    return "The timeout must be between 0.1 and 120 seconds.";
  return "";
});
const checksDirty = computed(() => Object.keys(checksChanges.value).length > 0);

function addCheck() {
  checksForm.probes.push(probeRow({ name: "", url: "https://", expected_status: "" }));
}

function saveChecks() {
  return run("checks", "Saved. The dashboard uses the new list from its next check.", async () => {
    await control.save(checksChanges.value);
    fillChecksForm();
  });
}

/* ---------- Thresholds ---------- */

const thresholdsForm = reactive({
  usage: {
    cpu: { ...DEFAULT_USAGE_THRESHOLDS.cpu },
    gpu: { ...DEFAULT_USAGE_THRESHOLDS.gpu },
    memory: { ...DEFAULT_USAGE_THRESHOLDS.memory },
    disk: { ...DEFAULT_USAGE_THRESHOLDS.disk },
  },
  temp: {
    cpu: { ...DEFAULT_TEMP_THRESHOLDS.cpu },
    gpu: { ...DEFAULT_TEMP_THRESHOLDS.gpu },
    disk: { ...DEFAULT_TEMP_THRESHOLDS.disk },
  },
});

function savedUsage(): Record<UsageMetric, WarningThresholds> {
  const src = control.settings?.usage_thresholds;
  return {
    cpu: { ...(src?.cpu ?? DEFAULT_USAGE_THRESHOLDS.cpu) },
    gpu: { ...(src?.gpu ?? DEFAULT_USAGE_THRESHOLDS.gpu) },
    memory: { ...(src?.memory ?? DEFAULT_USAGE_THRESHOLDS.memory) },
    disk: { ...(src?.disk ?? DEFAULT_USAGE_THRESHOLDS.disk) },
  };
}

function savedTemp(): TempThresholds {
  const src = control.settings?.temp_thresholds;
  return {
    cpu: { ...(src?.cpu ?? DEFAULT_TEMP_THRESHOLDS.cpu) },
    gpu: { ...(src?.gpu ?? DEFAULT_TEMP_THRESHOLDS.gpu) },
    disk: { ...(src?.disk ?? DEFAULT_TEMP_THRESHOLDS.disk) },
  };
}

function fillThresholdsForm() {
  const u = savedUsage();
  const t = savedTemp();
  thresholdsForm.usage.cpu = u.cpu;
  thresholdsForm.usage.gpu = u.gpu;
  thresholdsForm.usage.memory = u.memory;
  thresholdsForm.usage.disk = u.disk;
  thresholdsForm.temp.cpu = t.cpu;
  thresholdsForm.temp.gpu = t.gpu;
  thresholdsForm.temp.disk = t.disk;
}

function resetThresholdsToDefaults() {
  thresholdsForm.usage.cpu = { ...DEFAULT_USAGE_THRESHOLDS.cpu };
  thresholdsForm.usage.gpu = { ...DEFAULT_USAGE_THRESHOLDS.gpu };
  thresholdsForm.usage.memory = { ...DEFAULT_USAGE_THRESHOLDS.memory };
  thresholdsForm.usage.disk = { ...DEFAULT_USAGE_THRESHOLDS.disk };
  thresholdsForm.temp.cpu = { ...DEFAULT_TEMP_THRESHOLDS.cpu };
  thresholdsForm.temp.gpu = { ...DEFAULT_TEMP_THRESHOLDS.gpu };
  thresholdsForm.temp.disk = { ...DEFAULT_TEMP_THRESHOLDS.disk };
}

function validPair(pair: WarningThresholds, max: number) {
  return (
    Number.isFinite(pair.warning) &&
    Number.isFinite(pair.critical) &&
    pair.warning > 0 &&
    pair.warning < pair.critical &&
    pair.critical <= max
  );
}

function samePair(a: WarningThresholds, b: WarningThresholds) {
  return a.warning === b.warning && a.critical === b.critical;
}

const thresholdsChanges = computed<Partial<Settings>>(() => {
  const changes: Partial<Settings> = {};
  if (!control.settings) return changes;
  const su = savedUsage();
  if (
    !samePair(thresholdsForm.usage.cpu, su.cpu) ||
    !samePair(thresholdsForm.usage.gpu, su.gpu) ||
    !samePair(thresholdsForm.usage.memory, su.memory) ||
    !samePair(thresholdsForm.usage.disk, su.disk)
  ) {
    changes.usage_thresholds = {
      cpu: { ...thresholdsForm.usage.cpu },
      gpu: { ...thresholdsForm.usage.gpu },
      memory: { ...thresholdsForm.usage.memory },
      disk: { ...thresholdsForm.usage.disk },
    };
  }
  const st = savedTemp();
  if (
    !samePair(thresholdsForm.temp.cpu, st.cpu) ||
    !samePair(thresholdsForm.temp.gpu, st.gpu) ||
    !samePair(thresholdsForm.temp.disk, st.disk)
  ) {
    changes.temp_thresholds = {
      cpu: { ...thresholdsForm.temp.cpu },
      gpu: { ...thresholdsForm.temp.gpu },
      disk: { ...thresholdsForm.temp.disk },
    };
  }
  return changes;
});

const thresholdsProblem = computed(() => {
  const u = thresholdsForm.usage;
  if (
    !validPair(u.cpu, 100) ||
    !validPair(u.gpu, 100) ||
    !validPair(u.memory, 100) ||
    !validPair(u.disk, 100)
  ) {
    return "Utilisation warning must be above 0%, below critical, and at most 100%.";
  }
  const t = thresholdsForm.temp;
  if (!validPair(t.cpu, 150) || !validPair(t.gpu, 150) || !validPair(t.disk, 150)) {
    return "Temperature warning must be above 0 °C, below critical, and at most 150 °C.";
  }
  return "";
});

const thresholdsDirty = computed(() => Object.keys(thresholdsChanges.value).length > 0);

function saveThresholds() {
  return run("thresholds", "Saved.", async () => {
    await control.save(thresholdsChanges.value);
    fillThresholdsForm();
  });
}

/* ---------- Alerts ---------- */

const alertsForm = reactive<AlertsFormState>({
  ...DEFAULT_ALERTS,
  rules: { ...DEFAULT_ALERT_RULES },
});
const alertsWebhookAuthReveal = ref(false);
const alertsRulesOpen = ref(false);

function trimSpaces(value: string): string {
  return value.replace(/^ +| +$/g, "");
}

function savedAlerts(): AlertsFormState {
  const raw = control.settings?.alerts;
  return {
    ...DEFAULT_ALERTS,
    ...(raw ?? {}),
    webhook_authorization: raw?.webhook_authorization ?? "",
    rules: { ...DEFAULT_ALERT_RULES, ...(raw?.rules ?? {}) },
  };
}

function fillAlertsForm() {
  const saved = savedAlerts();
  alertsForm.enabled = saved.enabled;
  alertsForm.desktop_notifications = saved.desktop_notifications;
  alertsForm.sustain_seconds = saved.sustain_seconds;
  alertsForm.cooldown_seconds = saved.cooldown_seconds;
  alertsForm.webhook_url = saved.webhook_url;
  alertsForm.webhook_format = saved.webhook_format;
  alertsForm.webhook_authorization = saved.webhook_authorization;
  Object.assign(alertsForm.rules, saved.rules);
}

const enabledAlertRuleCount = computed(() =>
  ALERT_RULE_KEYS.reduce((n, key) => n + (alertsForm.rules[key] ? 1 : 0), 0),
);

function enableAllAlertRules() {
  for (const key of ALERT_RULE_KEYS) {
    alertsForm.rules[key] = true;
  }
}

const alertsChanges = computed<Partial<Settings>>(() => {
  const saved = savedAlerts();
  const diff: Partial<AlertSettings> = {};
  if (alertsForm.enabled !== saved.enabled) diff.enabled = alertsForm.enabled;
  if (alertsForm.desktop_notifications !== saved.desktop_notifications) {
    diff.desktop_notifications = alertsForm.desktop_notifications;
  }
  if (alertsForm.sustain_seconds !== saved.sustain_seconds) {
    diff.sustain_seconds = alertsForm.sustain_seconds;
  }
  if (alertsForm.cooldown_seconds !== saved.cooldown_seconds) {
    diff.cooldown_seconds = alertsForm.cooldown_seconds;
  }
  const url = alertsForm.webhook_url.trim();
  if (url !== saved.webhook_url) diff.webhook_url = url;
  if (alertsForm.webhook_format !== saved.webhook_format) {
    diff.webhook_format = alertsForm.webhook_format;
  }
  const auth = trimSpaces(alertsForm.webhook_authorization);
  if (auth !== saved.webhook_authorization) {
    diff.webhook_authorization = auth;
  }
  const rulesDiff: Partial<AlertRules> = {};
  for (const key of ALERT_RULE_KEYS) {
    if (alertsForm.rules[key] !== saved.rules[key]) {
      rulesDiff[key] = alertsForm.rules[key];
    }
  }
  if (Object.keys(rulesDiff).length > 0) {
    diff.rules = rulesDiff;
  }
  return Object.keys(diff).length > 0 ? { alerts: diff as AlertSettings } : {};
});

const alertsAuthProblem = computed(() => {
  const auth = trimSpaces(alertsForm.webhook_authorization);
  if (auth === "") return "";
  if (auth.length > MAX_WEBHOOK_AUTH_LEN) {
    return `The webhook authorisation header can't be longer than ${MAX_WEBHOOK_AUTH_LEN} characters.`;
  }
  for (let i = 0; i < auth.length; i++) {
    const code = auth.charCodeAt(i);
    if (code < 0x20 || code > 0x7e) {
      return "The webhook authorisation header must use printable ASCII characters without line breaks.";
    }
  }
  return "";
});

const alertsProblem = computed(() => {
  if (
    !Number.isInteger(alertsForm.sustain_seconds) ||
    alertsForm.sustain_seconds < 1 ||
    alertsForm.sustain_seconds > 3600
  ) {
    return "The sustain window must be between 1 and 3600 seconds.";
  }
  if (
    !Number.isInteger(alertsForm.cooldown_seconds) ||
    alertsForm.cooldown_seconds < 0 ||
    alertsForm.cooldown_seconds > 86400
  ) {
    return "The cooldown must be between 0 and 86400 seconds.";
  }
  const url = alertsForm.webhook_url.trim();
  if (url !== "" && !/^https?:\/\//i.test(url)) {
    return "The webhook address must start with http:// or https://.";
  }
  if (alertsAuthProblem.value) {
    return alertsAuthProblem.value;
  }
  return "";
});

const alertsDirty = computed(() => Object.keys(alertsChanges.value).length > 0);
const alertsClockMs = ref(Date.now());
watch(
  () => control.status,
  () => {
    alertsClockMs.value = Date.now();
  },
);
const alertsSnoozed = computed(() => {
  const until = status.value?.alerts_snoozed_until_ms;
  return typeof until === "number" && until > alertsClockMs.value;
});
const alertsSnoozeRemaining = computed(() => {
  const until = status.value?.alerts_snoozed_until_ms;
  if (typeof until !== "number" || until <= alertsClockMs.value) return "";
  const mins = Math.max(1, Math.ceil((until - alertsClockMs.value) / 60_000));
  if (mins >= 60) {
    const h = Math.floor(mins / 60);
    const m = mins % 60;
    return m > 0 ? `${h}h ${m}m` : `${h}h`;
  }
  return `${mins} min`;
});

function saveAlerts() {
  return run("alerts", "Saved.", async () => {
    await control.save(alertsChanges.value);
    fillAlertsForm();
  });
}

function snoozeAlerts(minutes: number) {
  const done =
    minutes === 0
      ? "Alerts resumed."
      : minutes >= 60
        ? `Alerts muted for ${minutes / 60} hrs.`
        : `Alerts muted for ${minutes} min.`;
  return run("alerts", done, async () => {
    await control.snoozeAlerts(minutes);
    alertsClockMs.value = Date.now();
  });
}

async function sendTestAlert() {
  if (busy.alerts || alertsProblem.value) return;
  busy.alerts = true;
  try {
    const message = await control.testAlert({
      desktop_notifications: alertsForm.desktop_notifications,
      webhook_url: alertsForm.webhook_url.trim(),
      webhook_format: alertsForm.webhook_format,
      webhook_authorization: trimSpaces(alertsForm.webhook_authorization),
    });
    if (!unmounted) say("alerts", "ok", message);
  } catch (error) {
    if (!unmounted) say("alerts", "error", error instanceof Error ? error.message : String(error));
  } finally {
    if (!unmounted) busy.alerts = false;
  }
}

/* ---------- About ---------- */

const confirmingQuit = ref(false);

const uptime = computed(() => {
  const total = status.value?.uptime_secs ?? 0;
  const days = Math.floor(total / 86400);
  const hours = Math.floor((total % 86400) / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  if (days > 0) return `${days}d ${hours}h ${minutes}m`;
  if (hours > 0) return `${hours}h ${minutes}m`;
  if (minutes > 0) return `${minutes}m`;
  return "Less than a minute";
});

const footprintText = computed(() => {
  const fp = status.value?.footprint;
  if (!fp) return "—";
  const avg =
    Number.isFinite(fp.avg_tick_ms) && fp.avg_tick_ms > 0
      ? fp.avg_tick_ms
      : Number.isFinite(fp.last_tick_ms) && fp.last_tick_ms > 0
        ? fp.last_tick_ms
        : 0;
  const rss = Number.isFinite(fp.rss_mib) && fp.rss_mib > 0 ? fp.rss_mib : 0;
  const cpu = Number.isFinite(fp.cpu_percent) && fp.cpu_percent >= 0 ? fp.cpu_percent : 0;
  if (avg === 0 && rss === 0) return "—";
  if (rss > 0) {
    return `${avg.toFixed(1)} ms tick · ${rss.toFixed(1)} MiB RAM · ${cpu.toFixed(2)}% CPU`;
  }
  return `${avg.toFixed(1)} ms tick`;
});

function openSettingsFile() {
  return run("about", "", () => control.open("settings"));
}

async function quit() {
  await run("about", "", () => control.quit());
  if (!notes.about) lost.value = true;
  confirmingQuit.value = false;
}

/* ---------- Updates ---------- */

const update = computed(() => control.update);
const updateRelease = computed(() => update.value?.release ?? null);
const updateBusy = computed(() => {
  const p = update.value?.phase;
  return p === "checking" || p === "downloading" || p === "installing";
});
const updateCanInstall = computed(() => update.value?.eligibility === "supported");

function formatUpdateBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GiB`;
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KiB`;
  return `${bytes} B`;
}

function formatReleaseDate(iso?: string): string | null {
  if (!iso) return null;
  const date = iso.trim().split("T")[0];
  return /^\d{4}-\d{2}-\d{2}$/.test(date) ? date : null;
}

function shortSha256(hex: string): string {
  const clean = hex.trim();
  return clean.length >= 16 ? `${clean.slice(0, 8)}…${clean.slice(-6)}` : clean;
}

const updatePill = computed<{ label: string; cls: string }>(() => {
  const u = update.value;
  if (!u || u.phase === "idle") return { label: "Idle", cls: "state-off" };
  switch (u.phase) {
    case "checking":
      return { label: "Checking", cls: "state-off" };
    case "up_to_date":
      return { label: "Up to date", cls: "state-on" };
    case "available":
      return {
        label: u.release ? `v${u.release.version} available` : "Available",
        cls: "state-accent",
      };
    case "downloading":
      return { label: "Downloading", cls: "state-accent" };
    case "ready":
      return { label: "Ready", cls: "state-on" };
    case "installing":
      return { label: "Installing", cls: "state-accent" };
    case "error":
      return { label: "Error", cls: "state-failed" };
  }
});

const updateMetaText = computed(() => {
  const parts: string[] = [];
  const rel = updateRelease.value;
  const date = formatReleaseDate(rel?.published_at);
  if (date) parts.push(date);
  const size = rel?.asset_size || update.value?.staged?.size_bytes || 0;
  if (size > 0) parts.push(formatUpdateBytes(size));
  return parts.join(" · ");
});

const updateStageLabel = computed(() => {
  const stage = update.value?.progress?.stage;
  switch (stage) {
    case "fetching_checksums":
      return "Fetching SHA256SUMS.txt…";
    case "downloading_binary":
      return "Downloading vigil.exe…";
    case "verifying_checksum":
      return "Verifying Windows PE header & SHA-256…";
    case "ready_to_install":
      return "Finalising verified executable…";
    default:
      return "Preparing download…";
  }
});

const updateProgressPct = computed(() => {
  const p = update.value?.progress;
  if (!p) return 5;
  if (p.stage === "fetching_checksums") return 6;
  if (p.stage === "verifying_checksum" || p.stage === "ready_to_install") return 100;
  if (p.total_bytes && p.total_bytes > 0) {
    return Math.min(100, Math.max(0, Math.round((p.downloaded_bytes / p.total_bytes) * 100)));
  }
  return 25;
});

const updateProgressLabel = computed(() => {
  const p = update.value?.progress;
  if (!p) return "Preparing download…";
  if (p.total_bytes && p.total_bytes > 0) {
    return `${formatUpdateBytes(p.downloaded_bytes)} / ${formatUpdateBytes(p.total_bytes)} (${updateProgressPct.value}%)`;
  }
  if (p.downloaded_bytes > 0) return `${formatUpdateBytes(p.downloaded_bytes)} downloaded`;
  return "Preparing download…";
});

const updatePublishingNote = computed(() => {
  const u = update.value;
  if (!u || u.phase !== "up_to_date" || !u.latest_version) return "";
  if (u.latest_version !== u.current_version) {
    return `Tag v${u.latest_version} exists on GitHub, but vigil.exe and SHA256SUMS.txt are still being published.`;
  }
  return "";
});

const updateEligibilityNotice = computed(() => {
  const u = update.value;
  if (!u || (u.phase !== "available" && u.phase !== "ready")) return "";
  switch (u.eligibility) {
    case "cargo_checkout":
      return "Running from a Cargo development build: updates download and verify cleanly, then open the folder for manual replacement.";
    case "read_only_directory":
      return "Vigil's folder is read-only: updates download and verify cleanly, then open the folder so you can copy vigil.exe in place.";
    case "unsupported_platform":
      return "In-place self-updating is only available on Windows; open GitHub Releases to download builds for this platform.";
    default:
      return "";
  }
});

function checkUpdatesNow() {
  return run("updates", "", () => control.checkUpdates());
}

function downloadUpdateNow() {
  return run("updates", "", () => control.downloadUpdate());
}

function cancelUpdateNow() {
  return run("updates", "", () => control.cancelUpdate());
}

async function installUpdateNow() {
  await run("updates", "", () => control.installUpdate());
  if (!notes.updates) lost.value = true;
}

function skipAvailableUpdate() {
  const ver = updateRelease.value?.version;
  if (!ver) return;
  return run("updates", `Skipped automatic notices for v${ver}.`, () =>
    control.setUpdatePrefs({ skip_version: ver }),
  );
}

function toggleCheckOnLaunch(event: Event) {
  const checked = (event.target as HTMLInputElement).checked;
  return run("updates", "", () => control.setUpdatePrefs({ check_on_launch: checked }));
}

function openUpdateFolderNow() {
  return run("updates", "", () => control.openUpdateFolder());
}

/* ---------- Keeping up to date ---------- */

let timer: number | undefined;
let fastUpdateTimer: number | undefined;
let polling = false;
let unmounted = false;

async function loadInitial() {
  void control.refreshUpdate().catch(() => {});
  await Promise.all([
    control.refreshStatus(),
    control.loadSettings(),
    control.pollLogs(),
  ]);
  if (unmounted) return;
  fillServerForm();
  fillAuthForm();
  fillConnectionsForm();
  fillChecksForm();
  fillThresholdsForm();
  fillAlertsForm();
  ready.value = true;
  lost.value = false;
  nextTick(scrollToEnd);
}

async function poll() {
  if (document.hidden || polling || unmounted) return;
  polling = true;
  try {
    if (!ready.value) {
      await loadInitial();
    } else {
      await Promise.all([
        control.refreshStatus(),
        control.pollLogs(),
        control.refreshUpdate().catch(() => {}),
      ]);
      if (!unmounted) lost.value = false;
    }
  } catch {
    if (!unmounted) lost.value = true;
  } finally {
    polling = false;
  }
}

watch(
  updateBusy,
  (active) => {
    window.clearInterval(fastUpdateTimer);
    fastUpdateTimer = undefined;
    if (active && !unmounted) {
      fastUpdateTimer = window.setInterval(() => {
        if (!document.hidden && !unmounted) {
          control.refreshUpdate().catch(() => {});
        }
      }, 300);
    }
  },
  { immediate: true },
);

onMounted(async () => {
  polling = true;
  try {
    await loadInitial();
  } catch {
    if (!unmounted) lost.value = true;
  } finally {
    polling = false;
  }
  if (!unmounted) timer = window.setInterval(poll, POLL_MS);
});

onBeforeUnmount(() => {
  unmounted = true;
  window.clearInterval(timer);
  window.clearInterval(fastUpdateTimer);
  Object.values(noteTimers).forEach((t) => window.clearTimeout(t));
});

// The tray menu can stop, start or move the server too. Follow it unless
// the form has an unsaved edit in it.
watch(
  () => [status.value?.address, status.value?.port],
  (_now, before) => {
    if (!status.value || before[0] === undefined) return;
    const untouched =
      formAddress.value === before[0] && serverForm.port === before[1];
    if (untouched) fillServerForm();
  },
);
</script>

<template>
  <div class="container-fluid py-0 py-md-2 settings-root">
    <div v-if="lost" class="settings-banner" role="alert">
      <font-awesome-icon icon="fa-solid fa-triangle-exclamation" />
      <span>
        Vigil isn't answering. If you quit it, you can close this window. Otherwise
        this page carries on as soon as it is back.
      </span>
    </div>

    <template v-if="ready && status && control.settings">
      <section class="page-section mt-0">
        <div class="row g-2">
          <!-- Server -->
          <div class="col-sm-12 col-lg-7 d-flex">
            <div class="card panel-card flex-fill">
              <SectionHeader
                title="Server"
                subtitle="What other devices and browsers connect to"
                icon="fa-solid fa-server"
              >
                <template #right>
                  <span
                    class="state-pill"
                    :class="serving ? 'state-on' : status.error ? 'state-failed' : 'state-off'"
                  >
                    <span class="state-dot"></span>
                    {{ serving ? "Serving" : status.error ? "Not serving" : "Stopped" }}
                  </span>
                </template>
              </SectionHeader>
              <div class="panel-body">
                <div class="server-summary">
                  <div class="server-where">
                    <template v-if="serving">
                      <div class="eyebrow">Listening on</div>
                      <div class="mono-value">{{ status.listen }}</div>
                    </template>
                    <template v-else>
                      <div class="eyebrow">Not serving</div>
                      <div class="summary-text">
                        Nothing else can connect right now. This window keeps
                        monitoring.
                      </div>
                    </template>
                    <div v-if="status.error && !serving" class="field-error mt-1">
                      {{ status.error }}
                    </div>
                  </div>
                  <div class="button-row">
                    <button
                      v-if="serving"
                      type="button"
                      class="s-btn"
                      :disabled="busy.server"
                      @click="serverAction('stop')"
                    >
                      <font-awesome-icon icon="fa-solid fa-stop" /> Stop
                    </button>
                    <button
                      v-else
                      type="button"
                      class="s-btn s-btn-primary"
                      :disabled="busy.server"
                      @click="serverAction('start')"
                    >
                      <font-awesome-icon icon="fa-solid fa-play" /> Start
                    </button>
                    <button
                      type="button"
                      class="s-btn"
                      :disabled="busy.server || !serving"
                      @click="serverAction('restart')"
                    >
                      <font-awesome-icon icon="fa-solid fa-arrow-rotate-right" /> Restart
                    </button>
                    <button
                      type="button"
                      class="s-btn"
                      :disabled="busy.server || !serving"
                      title="Open the dashboard in your browser"
                      @click="openInBrowser"
                    >
                      <font-awesome-icon icon="fa-solid fa-up-right-from-square" />
                      Browser
                    </button>
                  </div>
                </div>

                <hr class="s-rule" />

                <form class="s-form" novalidate @submit.prevent="serverSavable && saveServer()">
                  <fieldset class="s-field">
                    <legend class="s-label">Who can connect</legend>
                    <label class="s-choice">
                      <input v-model="serverForm.scope" type="radio" value="local" />
                      <span>
                        <span class="choice-title">This computer only</span>
                        <span class="choice-help">Nothing else on the network can reach it.</span>
                      </span>
                    </label>
                    <label class="s-choice">
                      <input v-model="serverForm.scope" type="radio" value="network" />
                      <span>
                        <span class="choice-title">Any device on my network</span>
                        <span class="choice-help">
                          Listens on 0.0.0.0. Your firewall may ask to allow it.
                        </span>
                      </span>
                    </label>
                    <label class="s-choice">
                      <input v-model="serverForm.scope" type="radio" value="custom" />
                      <span>
                        <span class="choice-title">One address of this computer</span>
                        <span class="choice-help">
                          For a machine with several network adapters.
                        </span>
                      </span>
                    </label>
                    <input
                      v-if="serverForm.scope === 'custom'"
                      v-model="serverForm.custom"
                      type="text"
                      class="s-input mono mt-1"
                      placeholder="192.168.1.20"
                      aria-label="Address to listen on"
                      spellcheck="false"
                      autocomplete="off"
                    />
                  </fieldset>

                  <div class="s-field s-field-narrow">
                    <label class="s-label" for="settings-port">Port</label>
                    <input
                      id="settings-port"
                      v-model.number="serverForm.port"
                      type="number"
                      class="s-input mono"
                      min="1"
                      max="65535"
                      step="1"
                      :aria-invalid="!portValid"
                    />
                    <div v-if="!portValid" class="field-error">Between 1 and 65535.</div>
                    <div v-else class="field-help">The default is 4500.</div>
                  </div>

                  <div class="s-actions">
                    <button
                      type="submit"
                      class="s-btn s-btn-primary"
                      :disabled="!serverSavable || busy.server"
                    >
                      Save
                    </button>
                    <button
                      v-if="serverDirty"
                      type="button"
                      class="s-btn s-btn-quiet"
                      :disabled="busy.server"
                      @click="fillServerForm"
                    >
                      Discard
                    </button>
                    <span
                      v-if="notes.server"
                      class="s-note"
                      :class="`s-note-${notes.server.kind}`"
                      role="status"
                    >
                      {{ notes.server.text }}
                    </span>
                    <span v-else-if="serverDirty && serving" class="s-note">
                      Saving moves the server. Anyone connected reconnects.
                    </span>
                  </div>
                  <div v-if="fromCommandLine" class="field-help">
                    Vigil was started with <code>{{ fromCommandLine }}</code
                    >, which is used instead of the saved setting until you save
                    a different one here.
                  </div>
                </form>

                <hr class="s-rule" />

                <form class="s-form" novalidate @submit.prevent="!authProblem && authDirty && saveAuth()">
                  <div class="s-field">
                    <div class="d-flex align-items-center justify-content-between gap-2 mb-1">
                      <label class="s-label mb-0" for="settings-api-token">
                        Public API token
                      </label>
                      <span
                        class="state-pill state-pill-compact"
                        :class="apiTokenSet ? 'state-on' : 'state-off'"
                      >
                        <span class="state-dot"></span>
                        {{ apiTokenSet ? "Protected" : "Open" }}
                      </span>
                    </div>
                    <div class="token-row">
                      <input
                        id="settings-api-token"
                        v-model="authForm.token"
                        :type="authForm.reveal ? 'text' : 'password'"
                        class="s-input mono"
                        placeholder="Leave blank for open access"
                        spellcheck="false"
                        autocomplete="new-password"
                        :aria-invalid="!!authProblem"
                      />
                      <button
                        type="button"
                        class="s-btn s-btn-quiet"
                        :title="authForm.reveal ? 'Hide token' : 'Show token'"
                        @click="authForm.reveal = !authForm.reveal"
                      >
                        <font-awesome-icon
                          :icon="authForm.reveal ? 'fa-solid fa-eye-slash' : 'fa-solid fa-eye'"
                        />
                      </button>
                      <button
                        type="button"
                        class="s-btn"
                        :disabled="busy.auth"
                        title="Generate a random token"
                        @click="generateApiToken"
                      >
                        <font-awesome-icon icon="fa-solid fa-key" /> Generate
                      </button>
                    </div>
                    <div class="field-help">
                      Optional read-only token for public endpoints (<code>/system</code>,
                      <code>/metrics</code>, <code>/probes</code>, <code>/events</code> and
                      WebSockets). Local windows stay unaffected.
                    </div>
                  </div>
                  <div class="s-actions">
                    <button
                      type="submit"
                      class="s-btn s-btn-primary"
                      :disabled="!authDirty || !!authProblem || busy.auth"
                    >
                      Save
                    </button>
                    <button
                      v-if="authDirty"
                      type="button"
                      class="s-btn s-btn-quiet"
                      :disabled="busy.auth"
                      @click="fillAuthForm"
                    >
                      Discard
                    </button>
                    <button
                      v-if="apiTokenSet"
                      type="button"
                      class="s-btn s-btn-danger"
                      :disabled="busy.auth"
                      @click="clearAuth"
                    >
                      Clear
                    </button>
                    <span
                      v-if="notes.auth"
                      class="s-note"
                      :class="`s-note-${notes.auth.kind}`"
                      role="status"
                    >
                      {{ notes.auth.text }}
                    </span>
                    <span v-else-if="authProblem" class="s-note s-note-error">
                      {{ authProblem }}
                    </span>
                    <span v-else class="s-note">Applied live without restarting the server.</span>
                  </div>
                </form>
              </div>
            </div>
          </div>

          <!-- Connections -->
          <div class="col-sm-12 col-lg-5 d-flex">
            <div class="card panel-card flex-fill">
              <SectionHeader
                title="Connections"
                subtitle="Live viewers and how often they update"
                icon="fa-solid fa-users"
              />
              <div class="panel-body">
                <div class="eyebrow">Live connections</div>
                <div class="usage-line">
                  <span class="usage-count">{{ status.connections.active }}</span>
                  <span class="usage-of">of {{ status.connections.max }} in use</span>
                </div>
                <div
                  class="usage-bar"
                  role="progressbar"
                  aria-label="Live connections in use"
                  :aria-valuenow="status.connections.active"
                  aria-valuemin="0"
                  :aria-valuemax="status.connections.max"
                >
                  <div class="usage-fill" :style="{ width: `${usage}%` }"></div>
                </div>
                <div class="field-help">
                  Vigil's own windows aren't counted and can't be locked out.
                </div>

                <hr class="s-rule" />

                <form class="s-form" novalidate @submit.prevent="connectionsSavable && saveConnections()">
                  <div class="s-pair">
                    <div class="s-field">
                      <label class="s-label" for="settings-max">Connection limit</label>
                      <input
                        id="settings-max"
                        v-model.number="connectionsForm.max"
                        type="number"
                        class="s-input mono"
                        min="0"
                        max="10000"
                        step="1"
                      />
                      <div class="field-help">
                        Further viewers are turned away. 0 allows none.
                      </div>
                    </div>
                    <div class="s-field">
                      <label class="s-label" for="settings-interval">Update every</label>
                      <div class="s-suffixed">
                        <input
                          id="settings-interval"
                          v-model.number="connectionsForm.interval"
                          type="number"
                          class="s-input mono"
                          min="0.1"
                          max="3600"
                          step="0.1"
                        />
                        <span>seconds</span>
                      </div>
                      <div class="field-help">How often readings are taken and sent.</div>
                    </div>
                  </div>
                  <div v-if="!connectionsValid" class="field-error">
                    The limit is 0 to 10000 and the interval 0.1 to 3600 seconds.
                  </div>
                  <div class="s-actions">
                    <button
                      type="submit"
                      class="s-btn s-btn-primary"
                      :disabled="!connectionsSavable || busy.connections"
                    >
                      Save
                    </button>
                    <span
                      v-if="notes.connections"
                      class="s-note"
                      :class="`s-note-${notes.connections.kind}`"
                      role="status"
                    >
                      {{ notes.connections.text }}
                    </span>
                    <span v-else class="s-note">
                      Takes effect straight away. Nobody is disconnected.
                    </span>
                  </div>
                </form>
              </div>
            </div>
          </div>
        </div>
      </section>

      <!-- Logs -->
      <section class="page-section">
        <div class="card panel-card">
          <SectionHeader
            title="Logs"
            subtitle="What Vigil has written since it started"
            icon="fa-solid fa-list-ul"
          />
          <div class="panel-body">
            <div class="log-toolbar">
              <label class="s-switch">
                <input
                  type="checkbox"
                  class="form-check-input"
                  :checked="control.settings.logging_enabled"
                  :disabled="busy.logs"
                  @change="
                    setLogging({
                      logging_enabled: ($event.target as HTMLInputElement).checked,
                    })
                  "
                />
                <span>Keep a log</span>
              </label>
              <label class="s-inline">
                <span>Level</span>
                <select
                  class="s-input s-select"
                  :value="shownLogLevel"
                  :disabled="busy.logs || status.log_level_locked"
                  @change="
                    setLogging({ log_level: ($event.target as HTMLSelectElement).value })
                  "
                >
                  <option v-for="level in LOG_LEVELS" :key="level" :value="level">
                    {{ level }}
                  </option>
                </select>
              </label>
              <input
                v-model="filter"
                type="search"
                class="s-input log-filter"
                placeholder="Filter"
                aria-label="Filter log lines"
              />
              <span class="toolbar-space"></span>
              <span
                v-if="notes.logs"
                class="s-note"
                :class="`s-note-${notes.logs.kind}`"
                role="status"
              >
                {{ notes.logs.text }}
              </span>
              <label class="s-switch">
                <input v-model="follow" type="checkbox" class="form-check-input" />
                <span>Follow</span>
              </label>
              <button type="button" class="s-btn" :disabled="busy.logs" @click="openLogs">
                <font-awesome-icon icon="fa-solid fa-folder-open" /> Open log folder
              </button>
            </div>
            <div v-if="status.log_level_locked" class="field-help mb-2">
              The level is set by the <code>RUST_LOG</code> environment variable, so the
              choice here has no effect until Vigil is started without it.
            </div>
            <div
              ref="logBox"
              class="log-view"
              tabindex="0"
              role="log"
              aria-label="Log"
              @scroll="onLogScroll"
            >
              <div v-if="shownLogs.length === 0" class="log-empty">
                {{
                  control.logs.length > 0
                    ? "No lines match."
                    : control.settings.logging_enabled
                      ? "Nothing logged yet."
                      : "Logging is off."
                }}
              </div>
              <div
                v-for="line in shownLogs"
                :key="line.seq"
                class="log-line"
                :class="`log-${levelOf(line.text)}`"
              >
                {{ line.text }}
              </div>
            </div>
          </div>
        </div>
      </section>

      <!-- Thresholds & Alerts -->
      <section class="page-section">
        <div class="row g-2">
          <!-- Thresholds -->
          <div class="col-sm-12 col-lg-6 d-flex">
            <div class="card panel-card flex-fill">
              <SectionHeader
                title="Thresholds"
                subtitle="Warning and critical bands for gauges and alerts"
                icon="fa-solid fa-sliders"
              >
                <template #right>
                  <div class="unit-toggle" role="radiogroup" aria-label="Display temperature unit">
                    <button
                      type="button"
                      role="radio"
                      class="unit-pill"
                      :class="{ active: tempUnit.unit === 'c' }"
                      :aria-checked="tempUnit.unit === 'c'"
                      title="Show temperatures in Celsius (°C)"
                      aria-label="Celsius"
                      @click="tempUnit.choose('c')"
                    >
                      °C
                    </button>
                    <button
                      type="button"
                      role="radio"
                      class="unit-pill"
                      :class="{ active: tempUnit.unit === 'f' }"
                      :aria-checked="tempUnit.unit === 'f'"
                      title="Show temperatures in Fahrenheit (°F)"
                      aria-label="Fahrenheit"
                      @click="tempUnit.choose('f')"
                    >
                      °F
                    </button>
                  </div>
                </template>
              </SectionHeader>
              <div class="panel-body">
                <form
                  class="s-form"
                  novalidate
                  @submit.prevent="!thresholdsProblem && thresholdsDirty && saveThresholds()"
                >
                  <div class="threshold-grid">
                    <div class="eyebrow">Utilisation (%)</div>
                    <div class="eyebrow">Warning</div>
                    <div class="eyebrow">Critical</div>

                    <label class="threshold-label" for="u-cpu-w">CPU</label>
                    <input
                      id="u-cpu-w"
                      v-model.number="thresholdsForm.usage.cpu.warning"
                      type="number"
                      class="s-input mono"
                      min="0.1"
                      max="100"
                      step="any"
                    />
                    <input
                      id="u-cpu-c"
                      v-model.number="thresholdsForm.usage.cpu.critical"
                      type="number"
                      class="s-input mono"
                      min="0.1"
                      max="100"
                      step="any"
                    />

                    <label class="threshold-label" for="u-gpu-w">GPU</label>
                    <input
                      id="u-gpu-w"
                      v-model.number="thresholdsForm.usage.gpu.warning"
                      type="number"
                      class="s-input mono"
                      min="0.1"
                      max="100"
                      step="any"
                    />
                    <input
                      id="u-gpu-c"
                      v-model.number="thresholdsForm.usage.gpu.critical"
                      type="number"
                      class="s-input mono"
                      min="0.1"
                      max="100"
                      step="any"
                    />

                    <label class="threshold-label" for="u-mem-w">Memory</label>
                    <input
                      id="u-mem-w"
                      v-model.number="thresholdsForm.usage.memory.warning"
                      type="number"
                      class="s-input mono"
                      min="0.1"
                      max="100"
                      step="any"
                    />
                    <input
                      id="u-mem-c"
                      v-model.number="thresholdsForm.usage.memory.critical"
                      type="number"
                      class="s-input mono"
                      min="0.1"
                      max="100"
                      step="any"
                    />

                    <label class="threshold-label" for="u-disk-w">Disk</label>
                    <input
                      id="u-disk-w"
                      v-model.number="thresholdsForm.usage.disk.warning"
                      type="number"
                      class="s-input mono"
                      min="0.1"
                      max="100"
                      step="any"
                    />
                    <input
                      id="u-disk-c"
                      v-model.number="thresholdsForm.usage.disk.critical"
                      type="number"
                      class="s-input mono"
                      min="0.1"
                      max="100"
                      step="any"
                    />
                  </div>

                  <hr class="s-rule my-1" />

                  <div class="threshold-grid">
                    <div class="eyebrow">Temperature (°C)</div>
                    <div class="eyebrow">Warning</div>
                    <div class="eyebrow">Critical</div>

                    <label class="threshold-label" for="t-cpu-w">CPU</label>
                    <input
                      id="t-cpu-w"
                      v-model.number="thresholdsForm.temp.cpu.warning"
                      type="number"
                      class="s-input mono"
                      min="0.1"
                      max="150"
                      step="any"
                    />
                    <input
                      id="t-cpu-c"
                      v-model.number="thresholdsForm.temp.cpu.critical"
                      type="number"
                      class="s-input mono"
                      min="0.1"
                      max="150"
                      step="any"
                    />

                    <label class="threshold-label" for="t-gpu-w">GPU</label>
                    <input
                      id="t-gpu-w"
                      v-model.number="thresholdsForm.temp.gpu.warning"
                      type="number"
                      class="s-input mono"
                      min="0.1"
                      max="150"
                      step="any"
                    />
                    <input
                      id="t-gpu-c"
                      v-model.number="thresholdsForm.temp.gpu.critical"
                      type="number"
                      class="s-input mono"
                      min="0.1"
                      max="150"
                      step="any"
                    />

                    <label class="threshold-label" for="t-disk-w">Drive</label>
                    <input
                      id="t-disk-w"
                      v-model.number="thresholdsForm.temp.disk.warning"
                      type="number"
                      class="s-input mono"
                      min="0.1"
                      max="150"
                      step="any"
                    />
                    <input
                      id="t-disk-c"
                      v-model.number="thresholdsForm.temp.disk.critical"
                      type="number"
                      class="s-input mono"
                      min="0.1"
                      max="150"
                      step="any"
                    />
                  </div>
                  <div class="field-help mt-0">
                    Temperature thresholds are always configured and evaluated in °C regardless of the display unit.
                  </div>

                  <div class="s-actions">
                    <button
                      type="submit"
                      class="s-btn s-btn-primary"
                      :disabled="!thresholdsDirty || !!thresholdsProblem || busy.thresholds"
                    >
                      Save
                    </button>
                    <button
                      v-if="thresholdsDirty"
                      type="button"
                      class="s-btn s-btn-quiet"
                      :disabled="busy.thresholds"
                      @click="fillThresholdsForm"
                    >
                      Discard
                    </button>
                    <button
                      type="button"
                      class="s-btn s-btn-quiet"
                      :disabled="busy.thresholds"
                      @click="resetThresholdsToDefaults"
                    >
                      Defaults
                    </button>
                    <span
                      v-if="notes.thresholds"
                      class="s-note"
                      :class="`s-note-${notes.thresholds.kind}`"
                      role="status"
                    >
                      {{ notes.thresholds.text }}
                    </span>
                    <span
                      v-else-if="thresholdsProblem"
                      class="s-note s-note-error"
                    >
                      {{ thresholdsProblem }}
                    </span>
                    <span v-else class="s-note">Shared by colours and alerts.</span>
                  </div>
                </form>
              </div>
            </div>
          </div>

          <!-- Alerts & Notifications -->
          <div class="col-sm-12 col-lg-6 d-flex">
            <div class="card panel-card flex-fill">
              <SectionHeader
                title="Alerts & Notifications"
                subtitle="Sustained breach detection, tray alerts and webhooks"
                icon="fa-solid fa-bell"
              >
                <template #right>
                  <span
                    class="state-pill"
                    :class="
                      !alertsForm.enabled
                        ? 'state-off'
                        : alertsSnoozed
                          ? 'state-warn'
                          : 'state-on'
                    "
                  >
                    <span class="state-dot"></span>
                    {{ !alertsForm.enabled ? "Off" : alertsSnoozed ? "Muted" : "On" }}
                  </span>
                </template>
              </SectionHeader>
              <div class="panel-body">
                <form
                  class="s-form"
                  novalidate
                  @submit.prevent="!alertsProblem && alertsDirty && saveAlerts()"
                >
                  <div class="alert-toggles">
                    <label class="s-switch">
                      <input
                        v-model="alertsForm.enabled"
                        type="checkbox"
                        class="form-check-input"
                      />
                      <span>Enable sustained alerts</span>
                    </label>
                    <label class="s-switch">
                      <input
                        v-model="alertsForm.desktop_notifications"
                        type="checkbox"
                        class="form-check-input"
                      />
                      <span>Desktop alerts (Windows tray)</span>
                    </label>
                  </div>

                  <div class="s-pair">
                    <div class="s-field">
                      <label class="s-label" for="alerts-sustain">Sustain for</label>
                      <div class="s-suffixed">
                        <input
                          id="alerts-sustain"
                          v-model.number="alertsForm.sustain_seconds"
                          type="number"
                          class="s-input mono"
                          min="1"
                          max="3600"
                          step="1"
                        />
                        <span>seconds</span>
                      </div>
                      <div class="field-help">Continuous breach before alerting.</div>
                    </div>
                    <div class="s-field">
                      <label class="s-label" for="alerts-cooldown">Cooldown</label>
                      <div class="s-suffixed">
                        <input
                          id="alerts-cooldown"
                          v-model.number="alertsForm.cooldown_seconds"
                          type="number"
                          class="s-input mono"
                          min="0"
                          max="86400"
                          step="1"
                        />
                        <span>seconds</span>
                      </div>
                      <div class="field-help">Minimum gap between repeat alerts.</div>
                    </div>
                  </div>

                  <div class="s-field">
                    <label class="s-label" for="alerts-webhook">Webhook URL</label>
                    <input
                      id="alerts-webhook"
                      v-model="alertsForm.webhook_url"
                      type="url"
                      class="s-input mono"
                      placeholder="https://ntfy.sh/vigil-alerts (optional)"
                      spellcheck="false"
                      autocomplete="off"
                    />
                    <div class="field-help">
                      Supports ntfy, Discord, Slack, or generic JSON POST.
                    </div>
                  </div>

                  <div class="s-field s-field-narrow">
                    <label class="s-label" for="alerts-format">Webhook format</label>
                    <select
                      id="alerts-format"
                      v-model="alertsForm.webhook_format"
                      class="s-input s-select"
                    >
                      <option
                        v-for="fmt in WEBHOOK_FORMATS"
                        :key="fmt.id"
                        :value="fmt.id"
                      >
                        {{ fmt.label }}
                      </option>
                    </select>
                  </div>

                  <div class="s-field">
                    <label class="s-label" for="alerts-webhook-auth">
                      Webhook Authorization header
                    </label>
                    <div class="token-row">
                      <input
                        id="alerts-webhook-auth"
                        v-model="alertsForm.webhook_authorization"
                        :type="alertsWebhookAuthReveal ? 'text' : 'password'"
                        class="s-input mono"
                        :aria-invalid="!!alertsAuthProblem"
                        placeholder="Bearer <token> (optional)"
                        spellcheck="false"
                        autocomplete="off"
                      />
                      <button
                        type="button"
                        class="s-btn s-btn-icon"
                        :aria-label="
                          alertsWebhookAuthReveal
                            ? 'Hide authorisation header'
                            : 'Show authorisation header'
                        "
                        :title="
                          alertsWebhookAuthReveal
                            ? 'Hide authorisation header'
                            : 'Show authorisation header'
                        "
                        @click="alertsWebhookAuthReveal = !alertsWebhookAuthReveal"
                      >
                        <font-awesome-icon
                          :icon="
                            alertsWebhookAuthReveal ? 'fa-solid fa-eye-slash' : 'fa-solid fa-eye'
                          "
                        />
                      </button>
                    </div>
                    <div class="field-help">
                      Sent as the HTTP <code>Authorization</code> header on webhook requests (for
                      example, private ntfy topics).
                    </div>
                  </div>

                  <div class="rules-section">
                    <div class="rules-header">
                      <button
                        type="button"
                        class="rules-disclosure"
                        :aria-expanded="alertsRulesOpen"
                        :aria-controls="alertsRulesOpen ? 'alert-rules-grid' : undefined"
                        @click="alertsRulesOpen = !alertsRulesOpen"
                      >
                        <font-awesome-icon
                          :icon="
                            alertsRulesOpen ? 'fa-solid fa-chevron-up' : 'fa-solid fa-chevron-down'
                          "
                        />
                        <span class="rules-title">Alert rules</span>
                        <span
                          class="rules-count"
                          :class="{ 'rules-count-filtered': enabledAlertRuleCount < ALERT_RULE_KEYS.length }"
                        >
                          {{ enabledAlertRuleCount }}/{{ ALERT_RULE_KEYS.length }} enabled
                        </span>
                      </button>
                      <button
                        v-if="enabledAlertRuleCount < ALERT_RULE_KEYS.length"
                        type="button"
                        class="s-btn s-btn-quiet s-btn-small"
                        :disabled="busy.alerts"
                        @click="enableAllAlertRules"
                      >
                        Enable all
                      </button>
                    </div>
                    <div v-if="alertsRulesOpen" id="alert-rules-grid" class="rules-panel">
                      <div
                        v-for="group in ALERT_RULE_GROUPS"
                        :key="group.title"
                        class="rules-group"
                      >
                        <div class="eyebrow">{{ group.title }}</div>
                        <div class="rules-grid">
                          <label
                            v-for="rule in group.rules"
                            :key="rule.key"
                            class="s-switch"
                          >
                            <input
                              v-model="alertsForm.rules[rule.key]"
                              type="checkbox"
                              class="form-check-input"
                              :disabled="busy.alerts"
                            />
                            <span>{{ rule.label }}</span>
                          </label>
                        </div>
                      </div>
                    </div>
                  </div>

                  <div class="s-actions">
                    <button
                      type="submit"
                      class="s-btn s-btn-primary"
                      :disabled="!alertsDirty || !!alertsProblem || busy.alerts"
                    >
                      Save
                    </button>
                    <button
                      v-if="alertsDirty"
                      type="button"
                      class="s-btn s-btn-quiet"
                      :disabled="busy.alerts"
                      @click="fillAlertsForm"
                    >
                      Discard
                    </button>
                    <button
                      type="button"
                      class="s-btn"
                      :disabled="busy.alerts || !!alertsProblem"
                      @click="sendTestAlert"
                    >
                      <font-awesome-icon icon="fa-solid fa-bell" /> Send test
                    </button>
                    <span
                      v-if="notes.alerts"
                      class="s-note"
                      :class="`s-note-${notes.alerts.kind}`"
                      role="status"
                    >
                      {{ notes.alerts.text }}
                    </span>
                    <span v-else-if="alertsProblem" class="s-note s-note-error">
                      {{ alertsProblem }}
                    </span>
                  </div>

                  <hr class="s-rule my-2" />

                  <div class="snooze-row">
                    <div class="snooze-info">
                      <span class="s-label mb-0">Maintenance mute</span>
                      <span class="field-help mt-0">
                        <template v-if="alertsSnoozed">
                          Notifications muted for {{ alertsSnoozeRemaining }} — incidents still record.
                        </template>
                        <template v-else>
                          Pause desktop and webhook alerts while incidents still record.
                        </template>
                      </span>
                    </div>
                    <div class="snooze-actions">
                      <button
                        v-if="alertsSnoozed"
                        type="button"
                        class="s-btn"
                        :disabled="busy.alerts"
                        @click="snoozeAlerts(0)"
                      >
                        <font-awesome-icon icon="fa-solid fa-bell" /> Resume alerts
                      </button>
                      <template v-else>
                        <button
                          type="button"
                          class="s-btn"
                          :disabled="busy.alerts"
                          @click="snoozeAlerts(30)"
                        >
                          <font-awesome-icon icon="fa-solid fa-bell-slash" /> Mute 30 min
                        </button>
                        <button
                          type="button"
                          class="s-btn"
                          :disabled="busy.alerts"
                          @click="snoozeAlerts(120)"
                        >
                          <font-awesome-icon icon="fa-solid fa-bell-slash" /> Mute 2 hrs
                        </button>
                      </template>
                    </div>
                  </div>
                </form>
              </div>
            </div>
          </div>
        </div>
      </section>

      <section class="page-section">
        <div class="row g-2">
          <!-- Service checks -->
          <div class="col-sm-12 col-lg-7 d-flex">
            <div class="card panel-card flex-fill">
              <SectionHeader
                title="Service checks"
                subtitle="Addresses the dashboard checks are up"
                icon="fa-solid fa-heart-pulse"
              />
              <div class="panel-body">
                <form class="s-form" novalidate @submit.prevent="!checksProblem && checksDirty && saveChecks()">
                  <div v-if="checksForm.probes.length === 0" class="field-help">
                    No service checks configured yet. Add an <code>http://</code>,
                    <code>https://</code> or <code>tcp://host:port</code> target below to monitor
                    uptime, latency and TLS expiry.
                  </div>
                  <div
                    v-for="(probe, index) in checksForm.probes"
                    :key="probe.id"
                    class="check-row"
                  >
                    <div class="check-row-main">
                      <input
                        v-model="probe.name"
                        type="text"
                        class="s-input check-name"
                        placeholder="Name"
                        :aria-label="`Name of check ${index + 1}`"
                        maxlength="60"
                      />
                      <input
                        v-model="probe.url"
                        type="text"
                        class="s-input mono check-url"
                        placeholder="https://... or tcp://host:port"
                        :aria-label="`Address of check ${index + 1}`"
                        spellcheck="false"
                      />
                      <button
                        type="button"
                        class="s-btn s-btn-quiet s-btn-icon"
                        :title="`Remove ${probe.name || 'this check'}`"
                        :aria-label="`Remove ${probe.name || 'this check'}`"
                        @click="checksForm.probes.splice(index, 1)"
                      >
                        <font-awesome-icon icon="fa-solid fa-xmark" />
                      </button>
                    </div>
                    <div class="check-row-expect">
                      <label class="check-expect-label" :for="`check-expected-${probe.id}`">
                        Expected status
                      </label>
                      <input
                        :id="`check-expected-${probe.id}`"
                        v-model="probe.expected_status"
                        type="text"
                        class="s-input mono check-expected"
                        :placeholder="isTcpProbe(probe.url) ? 'HTTP/HTTPS only' : '2xx–3xx'"
                        :disabled="isTcpProbe(probe.url) && !normaliseExpectedStatus(probe.expected_status)"
                        :aria-invalid="!!expectedStatusProblem(probe)"
                        spellcheck="false"
                        autocomplete="off"
                      />
                      <span class="check-expect-hint">
                        {{
                          isTcpProbe(probe.url)
                            ? "TCP checks test socket connectivity."
                            : "Optional HTTP codes, ranges or classes (e.g. 200, 204, 200-299, 2xx)."
                        }}
                      </span>
                    </div>
                  </div>
                  <div class="check-footer">
                    <button
                      type="button"
                      class="s-btn"
                      :disabled="checksForm.probes.length >= 50"
                      @click="addCheck"
                    >
                      <font-awesome-icon icon="fa-solid fa-plus" /> Add a check
                    </button>
                    <label class="s-inline">
                      <span>Give up after</span>
                      <input
                        v-model.number="checksForm.timeout"
                        type="number"
                        class="s-input mono s-input-short"
                        min="0.1"
                        max="120"
                        step="0.1"
                      />
                      <span>seconds</span>
                    </label>
                  </div>
                  <div class="s-actions">
                    <button
                      type="submit"
                      class="s-btn s-btn-primary"
                      :disabled="!checksDirty || !!checksProblem || busy.checks"
                    >
                      Save
                    </button>
                    <button
                      v-if="checksDirty"
                      type="button"
                      class="s-btn s-btn-quiet"
                      :disabled="busy.checks"
                      @click="fillChecksForm"
                    >
                      Discard
                    </button>
                    <span
                      v-if="notes.checks"
                      class="s-note"
                      :class="`s-note-${notes.checks.kind}`"
                      role="status"
                    >
                      {{ notes.checks.text }}
                    </span>
                    <span v-else-if="checksProblem" class="s-note s-note-error">
                      {{ checksProblem }}
                    </span>
                  </div>
                </form>
              </div>
            </div>
          </div>

          <!-- About -->
          <div class="col-sm-12 col-lg-5 d-flex">
            <div class="card panel-card flex-fill">
              <SectionHeader
                title="About"
                subtitle="This copy of Vigil"
                icon="fa-solid fa-circle-info"
              />
              <div class="panel-body">
                <dl class="about-list">
                  <dt>Version</dt>
                  <dd class="mono">{{ status.version }}</dd>
                  <dt>Running for</dt>
                  <dd>{{ uptime }}</dd>
                  <dt>Footprint</dt>
                  <dd class="mono">{{ footprintText }}</dd>
                  <dt>Settings file</dt>
                  <dd>
                    <span class="mono path">{{ status.paths.settings }}</span>
                    <button
                      type="button"
                      class="s-btn s-btn-quiet s-btn-small"
                      :disabled="busy.about"
                      @click="openSettingsFile"
                    >
                      Open
                    </button>
                  </dd>
                  <dt>Log file</dt>
                  <dd>
                    <span class="mono path">{{ status.paths.log }}</span>
                  </dd>
                </dl>

                <hr class="s-rule" />

                <div v-if="!confirmingQuit" class="s-actions">
                  <button type="button" class="s-btn s-btn-danger" @click="confirmingQuit = true">
                    <font-awesome-icon icon="fa-solid fa-power-off" /> Quit Vigil
                  </button>
                  <span
                    v-if="notes.about"
                    class="s-note"
                    :class="`s-note-${notes.about.kind}`"
                    role="status"
                  >
                    {{ notes.about.text }}
                  </span>
                  <span v-else class="s-note">
                    Closing this page leaves Vigil running.
                  </span>
                </div>
                <div v-else class="quit-confirm" role="alertdialog" aria-label="Quit Vigil">
                  <div>
                    Quit Vigil? Monitoring stops, the tray icon goes, and anyone
                    connected is disconnected.
                  </div>
                  <div class="s-actions">
                    <button
                      type="button"
                      class="s-btn s-btn-danger"
                      :disabled="busy.about"
                      @click="quit"
                    >
                      Quit
                    </button>
                    <button type="button" class="s-btn" @click="confirmingQuit = false">
                      Keep running
                    </button>
                  </div>
                </div>
              </div>
            </div>
          </div>
        </div>
      </section>

      <!-- Updates -->
      <section v-if="update" id="updates" class="page-section">
        <div class="row g-2">
          <div class="col-12 d-flex">
            <div class="card panel-card flex-fill">
              <SectionHeader
                title="Updates"
                subtitle="Check GitHub Releases, verify SHA-256 and update Vigil"
                icon="fa-solid fa-download"
              >
                <template #right>
                  <span class="state-pill" :class="updatePill.cls">
                    <span class="state-dot"></span>
                    {{ updatePill.label }}
                  </span>
                </template>
              </SectionHeader>
              <div class="panel-body update-body">
                <div class="update-top-row">
                  <label class="s-switch">
                    <input
                      type="checkbox"
                      class="form-check-input"
                      :checked="update.check_on_launch"
                      :disabled="update.phase === 'installing'"
                      @change="toggleCheckOnLaunch"
                    />
                    <span>Check for updates on launch</span>
                  </label>
                  <a
                    class="update-link mono"
                    :href="update.releases_url"
                    target="_blank"
                    rel="noopener noreferrer"
                  >
                    GitHub Releases
                    <font-awesome-icon icon="fa-solid fa-up-right-from-square" />
                  </a>
                </div>

                <!-- Idle / Up to date -->
                <template v-if="update.phase === 'idle' || update.phase === 'up_to_date'">
                  <div class="summary-text">
                    <template v-if="update.phase === 'up_to_date'">
                      Vigil <span class="mono">v{{ update.current_version }}</span> is up to date with the latest stable release.
                    </template>
                    <template v-else>
                      Currently running <span class="mono">v{{ update.current_version }}</span>. Checks <span class="mono">versyxdigital/vigil</span> on GitHub Releases.
                    </template>
                  </div>
                  <div v-if="updatePublishingNote" class="update-notice" role="status">
                    {{ updatePublishingNote }}
                  </div>
                  <div class="s-actions">
                    <button
                      type="button"
                      class="s-btn"
                      :disabled="busy.updates"
                      @click="checkUpdatesNow"
                    >
                      <font-awesome-icon icon="fa-solid fa-arrow-rotate-right" />
                      {{ update.phase === "up_to_date" ? "Check again" : "Check for updates" }}
                    </button>
                  </div>
                </template>

                <!-- Checking -->
                <template v-else-if="update.phase === 'checking'">
                  <div class="update-stage-row" role="status">
                    <font-awesome-icon icon="fa-solid fa-circle-notch" spin />
                    <span>Checking GitHub Releases for updates…</span>
                    <span class="mono update-muted">versyxdigital/vigil</span>
                  </div>
                </template>

                <!-- Available -->
                <template v-else-if="update.phase === 'available' && updateRelease">
                  <div class="update-version-row">
                    <div class="update-version-pair">
                      <span class="mono update-muted">v{{ update.current_version }}</span>
                      <span class="update-arrow" aria-hidden="true">→</span>
                      <span class="update-version-badge mono">v{{ updateRelease.version }}</span>
                    </div>
                    <span v-if="updateMetaText" class="mono update-muted">{{ updateMetaText }}</span>
                  </div>
                  <div v-if="updateRelease.body.trim()" class="update-notes" tabindex="0">
                    {{ updateRelease.body.trim() }}
                  </div>
                  <div v-if="updateEligibilityNotice" class="update-notice" role="status">
                    {{ updateEligibilityNotice }}
                  </div>
                  <div class="s-actions">
                    <button
                      type="button"
                      class="s-btn s-btn-primary"
                      :disabled="busy.updates"
                      @click="downloadUpdateNow"
                    >
                      <font-awesome-icon icon="fa-solid fa-download" />
                      {{ updateCanInstall ? "Download & update" : "Download & verify" }}
                    </button>
                    <button
                      type="button"
                      class="s-btn s-btn-quiet"
                      :disabled="busy.updates"
                      @click="skipAvailableUpdate"
                    >
                      Skip v{{ updateRelease.version }}
                    </button>
                    <span
                      v-if="notes.updates"
                      class="s-note"
                      :class="`s-note-${notes.updates.kind}`"
                      role="status"
                    >
                      {{ notes.updates.text }}
                    </span>
                  </div>
                </template>

                <!-- Downloading -->
                <template v-else-if="update.phase === 'downloading'">
                  <div class="update-version-row">
                    <div class="update-stage-row" role="status">
                      <font-awesome-icon icon="fa-solid fa-circle-notch" spin />
                      <span>{{ updateStageLabel }}</span>
                    </div>
                    <span v-if="updateRelease" class="mono update-version-badge">
                      v{{ updateRelease.version }}
                    </span>
                  </div>
                  <div
                    class="update-progress-track"
                    role="progressbar"
                    aria-label="Update download progress"
                    aria-valuemin="0"
                    aria-valuemax="100"
                    :aria-valuenow="updateProgressPct"
                  >
                    <div
                      class="update-progress-fill"
                      :style="{ width: `${updateProgressPct}%` }"
                    ></div>
                  </div>
                  <div class="update-version-row mono update-muted">
                    <span>{{ updateRelease?.asset_name || "vigil.exe" }}</span>
                    <span>{{ updateProgressLabel }}</span>
                  </div>
                  <div class="field-help">
                    Verifying Windows PE header and SHA-256 against GitHub Releases. Nothing restarts until you confirm.
                  </div>
                  <div class="s-actions">
                    <button
                      type="button"
                      class="s-btn s-btn-quiet"
                      :disabled="busy.updates"
                      @click="cancelUpdateNow"
                    >
                      Cancel
                    </button>
                  </div>
                </template>

                <!-- Ready -->
                <template v-else-if="update.phase === 'ready' && update.staged">
                  <div class="update-ready-box" role="status">
                    <div class="update-ready-title">
                      <font-awesome-icon icon="fa-solid fa-circle-check" />
                      <span>Vigil v{{ update.staged.version }} verified and ready</span>
                    </div>
                    <div class="mono update-muted">
                      sha256: {{ shortSha256(update.staged.sha256_hex) }}
                      <template v-if="updateMetaText"> · {{ updateMetaText }}</template>
                    </div>
                  </div>
                  <div v-if="updateEligibilityNotice" class="update-notice" role="status">
                    {{ updateEligibilityNotice }}
                  </div>
                  <div class="s-actions">
                    <button
                      v-if="updateCanInstall"
                      type="button"
                      class="s-btn s-btn-primary"
                      :disabled="busy.updates"
                      @click="installUpdateNow"
                    >
                      <font-awesome-icon icon="fa-solid fa-download" /> Install &amp; restart
                    </button>
                    <button
                      v-else
                      type="button"
                      class="s-btn s-btn-primary"
                      :disabled="busy.updates"
                      @click="openUpdateFolderNow"
                    >
                      <font-awesome-icon icon="fa-solid fa-folder-open" /> Open folder
                    </button>
                  </div>
                </template>

                <!-- Installing -->
                <template v-else-if="update.phase === 'installing'">
                  <div class="update-stage-row" role="status">
                    <font-awesome-icon icon="fa-solid fa-circle-notch" spin />
                    <span>Replacing vigil.exe and restarting Vigil…</span>
                  </div>
                  <div class="field-help">
                    Vigil will close briefly and relaunch automatically.
                  </div>
                </template>

                <!-- Error -->
                <template v-else-if="update.phase === 'error'">
                  <div class="update-error-box" role="alert">
                    {{ update.error || "Update failed." }}
                  </div>
                  <div class="s-actions">
                    <button
                      type="button"
                      class="s-btn"
                      :disabled="busy.updates"
                      @click="checkUpdatesNow"
                    >
                      <font-awesome-icon icon="fa-solid fa-arrow-rotate-right" /> Try again
                    </button>
                    <button
                      v-if="updateRelease"
                      type="button"
                      class="s-btn s-btn-quiet"
                      :disabled="busy.updates"
                      @click="downloadUpdateNow"
                    >
                      <font-awesome-icon icon="fa-solid fa-download" /> Retry download
                    </button>
                  </div>
                </template>
              </div>
            </div>
          </div>
        </div>
      </section>
    </template>
  </div>
</template>

<style scoped>
/* The palette tokens exist only in the dark theme (see dark.scss); each
   one here falls back to its light counterpart. */
.settings-root {
  --s-text: var(--text-primary);
  --s-text-2: var(--text-secondary);
  --s-muted: var(--text-muted);
  --s-border: var(--border-default);
  --s-rule: var(--border-subtle);
  --s-input: var(--bg-input);
  --s-hover: var(--bg-hover);
  --s-accent: var(--accent-ink);
  --s-ok: var(--status-ok);
  --s-warn: var(--status-warn);
  --s-crit: var(--status-crit);
  font-size: var(--fs-body);
}
.settings-root .panel-card {
  border-radius: 8px !important;
}
.settings-root :deep(.section-header) {
  border-bottom: none;
}
.settings-root :deep(.header-icon) {
  background: transparent;
  width: 1.25rem;
}

.panel-body,
.settings-banner {
  color: var(--s-text);
}

.mono {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
}

/* ---------- Banner ---------- */
.settings-banner {
  display: flex;
  align-items: center;
  gap: 0.6rem;
  margin-bottom: 0.5rem;
  padding: 0.6rem 0.9rem;
  border-radius: 8px;
  border: 1px solid color-mix(in srgb, var(--s-warn) 45%, transparent);
  background: color-mix(in srgb, var(--s-warn) 12%, transparent);
}
.settings-banner svg { color: var(--s-warn); flex-shrink: 0; }

/* ---------- Header pill ---------- */
.state-pill {
  display: inline-flex;
  align-items: center;
  gap: 0.5rem;
  padding: 0.4rem 0.85rem;
  border-radius: 999px;
  font-size: var(--fs-micro);
  font-weight: 700;
  letter-spacing: 0.12em;
  text-transform: uppercase;
  background: var(--bg-elevated);
  white-space: nowrap;
}
.state-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: currentColor;
}
.state-on { color: var(--status-ok); }
.state-warn { color: var(--status-warn); }
.state-off { color: var(--text-muted); }
.state-failed { color: var(--status-crit); }
.snooze-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 0.75rem;
  flex-wrap: wrap;
}
.snooze-info {
  display: flex;
  flex-direction: column;
  gap: 0.15rem;
}
.snooze-actions {
  display: inline-flex;
  align-items: center;
  gap: 0.45rem;
  flex-wrap: wrap;
}
.state-pill-compact {
  padding: 0.18rem 0.6rem;
  font-size: 0.65rem;
}
.token-row {
  display: flex;
  gap: 0.45rem;
  align-items: center;
}
.token-row .s-input {
  flex: 1 1 auto;
  min-width: 0;
}

/* ---------- Text ---------- */
.eyebrow,
.s-label {
  font-size: var(--fs-micro);
  font-weight: 700;
  letter-spacing: 0.12em;
  text-transform: uppercase;
  color: var(--s-muted);
  margin-bottom: 0.3rem;
}
legend.s-label { float: none; width: auto; }
.mono-value {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-display);
  font-weight: 600;
  line-height: 1.2;
  overflow-wrap: anywhere;
}
.summary-text { color: var(--s-text-2); max-width: 38ch; }
.field-help {
  font-size: var(--fs-caption);
  color: var(--s-muted);
  margin-top: 0.3rem;
}
.field-error {
  font-size: var(--fs-caption);
  color: var(--s-crit);
  margin-top: 0.3rem;
}
code {
  font-size: inherit;
  color: var(--s-text-2);
  background: var(--s-hover);
  padding: 0.05rem 0.3rem;
  border-radius: 4px;
}
.s-rule {
  margin: 0.9rem 0;
  border: 0;
  border-top: 1px solid var(--s-rule);
  opacity: 1;
}

/* ---------- Server summary ---------- */
.server-summary {
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: 0.9rem;
  flex-wrap: wrap;
}
.server-where { min-width: 0; }
.button-row {
  display: flex;
  gap: 0.4rem;
  flex-wrap: wrap;
}

/* ---------- Buttons ---------- */
.s-btn {
  display: inline-flex;
  align-items: center;
  gap: 0.45rem;
  padding: 0.4rem 0.8rem;
  border-radius: 6px;
  border: 1px solid var(--border-control);
  background: var(--s-input);
  color: var(--s-text);
  font-size: var(--fs-body);
  font-weight: 500;
  line-height: 1.3;
  white-space: nowrap;
  transition: background 0.15s ease, border-color 0.15s ease, color 0.15s ease;
}
.s-btn svg { font-size: var(--fs-caption); }
.s-btn:hover:not(:disabled) {
  background: var(--s-hover);
  border-color: var(--s-muted);
}
.s-btn:focus-visible,
.s-input:focus-visible,
.log-view:focus-visible {
  outline: 2px solid var(--s-accent);
  outline-offset: 1px;
}
.s-btn:disabled {
  opacity: 0.45;
  cursor: default;
}
.s-btn-primary {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--accent-on);
}
.s-btn-primary:hover:not(:disabled) {
  background: var(--accent-highlight);
  border-color: var(--accent-highlight);
}
.s-btn-danger {
  color: var(--s-crit);
  border-color: color-mix(in srgb, var(--s-crit) 45%, transparent);
  background: transparent;
}
.s-btn-danger:hover:not(:disabled) {
  background: color-mix(in srgb, var(--s-crit) 12%, transparent);
  border-color: var(--s-crit);
}
.s-btn-quiet {
  background: transparent;
  border-color: transparent;
  color: var(--s-text-2);
}
.s-btn-icon { padding: 0.4rem 0.55rem; }
.s-btn-small {
  padding: 0.15rem 0.5rem;
  font-size: var(--fs-caption);
  border-color: var(--s-border);
}

/* ---------- Forms ---------- */
.s-form {
  display: flex;
  flex-direction: column;
  gap: 0.8rem;
}
.s-field {
  margin: 0;
  padding: 0;
  border: 0;
  min-width: 0;
}
.s-field-narrow { max-width: 11rem; }
.s-pair {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(11rem, 1fr));
  gap: 0.8rem;
}
.s-input {
  display: block;
  width: 100%;
  padding: 0.4rem 0.6rem;
  border-radius: 6px;
  border: 1px solid var(--s-border);
  background: var(--s-input);
  color: var(--s-text);
  font-size: var(--fs-body);
  line-height: 1.3;
}
.s-input::placeholder { color: var(--s-muted); opacity: 0.7; }
.s-input:disabled { opacity: 0.5; }
.s-input[aria-invalid="true"] { border-color: var(--s-crit); }
.s-select {
  width: auto;
  padding-right: 1.6rem;
}
.s-select option { color: var(--text-primary); background: var(--bg-input); }
.s-input-short { width: 5.5rem; }
.s-suffixed {
  display: flex;
  align-items: center;
  gap: 0.5rem;
  color: var(--s-muted);
}
.s-choice {
  display: flex;
  align-items: flex-start;
  gap: 0.6rem;
  padding: 0.3rem 0;
  cursor: pointer;
}
.s-choice input {
  margin-top: 0.2rem;
  accent-color: var(--accent);
  flex-shrink: 0;
}
.choice-title { display: block; font-weight: 500; }
.choice-help {
  display: block;
  font-size: var(--fs-caption);
  color: var(--s-muted);
}
.s-actions {
  display: flex;
  align-items: center;
  gap: 0.5rem;
  flex-wrap: wrap;
}
.s-note {
  font-size: var(--fs-caption);
  color: var(--s-muted);
}
.s-note-ok { color: var(--s-ok); }
.s-note-error { color: var(--s-crit); }
.s-switch,
.s-inline {
  display: inline-flex;
  align-items: center;
  gap: 0.45rem;
  margin: 0;
  color: var(--s-text-2);
  white-space: nowrap;
}
.s-switch { cursor: pointer; }
.s-switch .form-check-input { margin: 0; }

/* ---------- Connections ---------- */
.usage-line {
  display: flex;
  align-items: baseline;
  gap: 0.5rem;
}
.usage-count {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-hero);
  font-weight: 600;
  line-height: 1.1;
}
.usage-of { color: var(--s-muted); }
.usage-bar {
  height: 6px;
  margin-top: 0.5rem;
  border-radius: 999px;
  background: var(--s-hover);
  overflow: hidden;
}
.usage-fill {
  height: 100%;
  border-radius: 999px;
  background: var(--accent-ink);
  transition: width 0.3s ease;
}

/* ---------- Logs ---------- */
.log-toolbar {
  display: flex;
  align-items: center;
  gap: 0.8rem;
  flex-wrap: wrap;
  margin-bottom: 0.6rem;
}
.toolbar-space { flex: 1 1 auto; }
.log-filter { width: 12rem; }
.log-view {
  height: 18rem;
  overflow: auto;
  padding: 0.6rem 0.75rem;
  border-radius: 8px;
  border: 1px solid var(--border-default);
  background: var(--bg-page);
  color: var(--text-secondary);
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-caption);
  line-height: 1.55;
}
.log-line {
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
.log-error { color: var(--status-crit); }
.log-warn { color: var(--status-warn); }
.log-debug,
.log-trace { color: var(--text-dim); }
.log-empty { color: var(--text-dim); }

/* ---------- Thresholds & Alerts ---------- */
.unit-toggle {
  display: inline-flex;
  align-items: center;
  gap: 2px;
  padding: 2px;
  border-radius: 999px;
  background: var(--bg-elevated);
  border: 1px solid var(--s-border);
}
.unit-pill {
  min-width: 30px;
  height: 22px;
  padding: 0 7px;
  border: 0;
  border-radius: 999px;
  background: transparent;
  color: var(--s-muted);
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  font-weight: 700;
  line-height: 1;
  cursor: pointer;
  transition: background 0.15s ease, color 0.15s ease;
}
.unit-pill:hover {
  color: var(--s-text);
}
.unit-pill.active {
  background: var(--accent-muted);
  color: var(--s-accent);
}
.unit-pill:focus-visible {
  outline: 2px solid var(--s-accent);
  outline-offset: 1px;
}
.threshold-grid {
  display: grid;
  grid-template-columns: 7.5rem minmax(4.5rem, 6.5rem) minmax(4.5rem, 6.5rem);
  gap: 0.4rem 0.6rem;
  align-items: center;
}
.threshold-label {
  font-size: var(--fs-body);
  font-weight: 500;
  color: var(--s-text-2);
  margin: 0;
}
.alert-toggles {
  display: flex;
  flex-wrap: wrap;
  gap: 0.9rem 1.25rem;
}
.rules-section {
  border-top: 1px solid var(--s-rule);
  padding-top: 0.65rem;
}
.rules-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 0.5rem;
}
.rules-disclosure {
  display: inline-flex;
  align-items: center;
  gap: 0.45rem;
  padding: 0.2rem 0.35rem;
  margin-left: -0.35rem;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--s-text);
  font-size: var(--fs-caption);
  cursor: pointer;
}
.rules-disclosure:hover {
  background: var(--s-hover);
}
.rules-disclosure:focus-visible {
  outline: 2px solid var(--s-accent);
  outline-offset: 1px;
}
.rules-disclosure svg {
  font-size: 0.65rem;
  color: var(--s-muted);
}
.rules-title {
  font-size: var(--fs-micro);
  font-weight: 700;
  letter-spacing: 0.12em;
  text-transform: uppercase;
  color: var(--s-muted);
}
.rules-count {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-caption);
  color: var(--s-muted);
}
.rules-count-filtered {
  color: var(--s-accent);
}
.rules-panel {
  margin-top: 0.55rem;
  padding: 0.65rem 0.75rem;
  border-radius: 7px;
  border: 1px solid var(--s-border);
  background: var(--s-input);
  display: flex;
  flex-direction: column;
  gap: 0.65rem;
}
.rules-group + .rules-group {
  border-top: 1px solid var(--s-rule);
  padding-top: 0.55rem;
}
.rules-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 0.4rem 0.8rem;
}

/* ---------- Service checks ---------- */
.check-row {
  display: flex;
  flex-direction: column;
  gap: 0.45rem;
  padding: 0.55rem;
  border-radius: 7px;
  border: 1px solid var(--s-rule);
}
.check-row-main {
  display: flex;
  align-items: center;
  gap: 0.4rem;
}
.check-row-expect {
  display: flex;
  align-items: center;
  gap: 0.5rem;
  flex-wrap: wrap;
}
.check-expect-label {
  margin: 0;
  font-size: var(--fs-caption);
  color: var(--s-muted);
  white-space: nowrap;
}
.check-expected {
  width: 9.5rem;
  flex: 0 0 auto;
}
.check-expect-hint {
  font-size: var(--fs-caption);
  color: var(--s-muted);
  min-width: 0;
}
.check-name { flex: 0 1 12rem; }
.check-url { flex: 1 1 14rem; min-width: 0; }
.check-footer {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 0.8rem;
  flex-wrap: wrap;
}

/* ---------- About ---------- */
.about-list {
  display: grid;
  grid-template-columns: max-content 1fr;
  gap: 0.45rem 1rem;
  margin: 0;
}
.about-list dt {
  font-size: var(--fs-micro);
  font-weight: 700;
  letter-spacing: 0.12em;
  text-transform: uppercase;
  color: var(--s-muted);
  padding-top: 0.2rem;
}
.about-list dd {
  margin: 0;
  display: flex;
  align-items: center;
  gap: 0.5rem;
  flex-wrap: wrap;
  min-width: 0;
}
.path {
  font-size: var(--fs-caption);
  color: var(--s-text-2);
  overflow-wrap: anywhere;
}
.quit-confirm {
  display: flex;
  flex-direction: column;
  gap: 0.6rem;
  padding: 0.7rem 0.8rem;
  border-radius: 8px;
  border: 1px solid color-mix(in srgb, var(--s-crit) 40%, transparent);
  background: color-mix(in srgb, var(--s-crit) 8%, transparent);
}

/* ---------- Updates ---------- */
.state-accent {
  color: var(--s-accent);
  background: color-mix(in srgb, var(--s-accent) 14%, transparent);
}
.update-body {
  display: flex;
  flex-direction: column;
  gap: 0.7rem;
}
.update-top-row,
.update-version-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 0.75rem;
  flex-wrap: wrap;
}
.update-version-pair,
.update-stage-row {
  display: inline-flex;
  align-items: center;
  gap: 0.45rem;
}
.update-version-badge {
  display: inline-flex;
  align-items: center;
  padding: 0.12rem 0.45rem;
  border-radius: 5px;
  font-size: var(--fs-caption);
  font-weight: 600;
  color: var(--s-accent);
  background: color-mix(in srgb, var(--s-accent) 15%, transparent);
  border: 1px solid color-mix(in srgb, var(--s-accent) 42%, transparent);
}
.update-arrow { color: var(--s-muted); }
.update-muted { color: var(--s-muted); font-size: var(--fs-caption); }
.update-link {
  display: inline-flex;
  align-items: center;
  gap: 0.35rem;
  font-size: var(--fs-caption);
  color: var(--s-accent);
  text-decoration: none;
}
.update-link:hover { text-decoration: underline; }
.update-notes {
  max-height: 11rem;
  overflow-y: auto;
  padding: 0.65rem 0.75rem;
  border-radius: 7px;
  border: 1px solid var(--s-border);
  background: var(--s-input);
  font-size: var(--fs-caption);
  color: var(--s-text-2);
  white-space: pre-wrap;
  line-height: 1.45;
}
.update-notice {
  padding: 0.55rem 0.7rem;
  border-radius: 7px;
  border: 1px solid color-mix(in srgb, var(--s-warn) 40%, transparent);
  background: color-mix(in srgb, var(--s-warn) 10%, transparent);
  font-size: var(--fs-caption);
  color: var(--s-text-2);
}
.update-progress-track {
  width: 100%;
  height: 7px;
  border-radius: 999px;
  background: var(--s-rule);
  overflow: hidden;
}
.update-progress-fill {
  height: 100%;
  border-radius: 999px;
  background: var(--accent-primary, var(--s-accent));
  transition: width 0.2s ease;
}
.update-ready-box {
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
  padding: 0.65rem 0.75rem;
  border-radius: 7px;
  border: 1px solid color-mix(in srgb, var(--s-ok) 40%, transparent);
  background: color-mix(in srgb, var(--s-ok) 10%, transparent);
}
.update-ready-title {
  display: inline-flex;
  align-items: center;
  gap: 0.45rem;
  font-weight: 600;
  color: var(--s-ok);
}
.update-error-box {
  padding: 0.65rem 0.75rem;
  border-radius: 7px;
  border: 1px solid color-mix(in srgb, var(--s-crit) 40%, transparent);
  background: color-mix(in srgb, var(--s-crit) 9%, transparent);
  font-size: var(--fs-caption);
  color: var(--s-text);
}

@media (max-width: 575.98px) {
  .check-row-main { flex-wrap: wrap; }
  .check-name { flex: 1 1 100%; }
  .check-expected { width: 100%; }
  .log-filter { width: 100%; }
  .toolbar-space { display: none; }
  .rules-grid { grid-template-columns: 1fr; }
}
</style>
