import type {
  HistoryResponse,
  RealtimeSystemResponse,
  SystemResponse,
} from "@/interfaces/SystemResponse";
import type {
  ConnectionStatus,
  ConnectionTypes,
} from "@/interfaces/types/ConnectionTypes";
import type { ProcessInformation } from "@/interfaces/SystemInformation";
import type { ProcessMetric } from "@/interfaces/types/SystemTypes";
import { markRaw } from "vue";
import { defineStore } from "pinia";
import { useLoadingStore } from "./loading";
import { useAuthStore } from "./auth";
import { config } from "@/config";
import { diskThroughput, shownDisks } from "@/utilities/hardware";

/** How many readings the compact layout's sparklines keep: a minute's
 *  worth at the collector's usual one a second. */
export const HISTORY_LENGTH = 60;
/** How many readings the full dashboard's line charts keep: 15 minutes
 *  at the default 1 s push interval, matching the collector's ring buffer. */
export const LONG_HISTORY_LENGTH = 900;

/** How long the live feed waits before it is tried again, after it failed
 *  or was lost. Each failed try doubles the wait, up to the longest, and
 *  the first frame that arrives brings it back to the shortest. */
export const RETRY_FIRST_MS = 1_000;
export const RETRY_LONGEST_MS = 30_000;

/** The live feed is taken as lost when no frame has come for this many
 *  times the longest of the latest gaps between its frames, and never
 *  sooner than ``QUIET_SHORTEST_MS`` (also how long its first frame may
 *  take). A machine that sleeps, is switched off or loses its network
 *  ends the feed without a word, and a browser may not see the socket
 *  close for several minutes. */
export const QUIET_GAPS = 3;
export const QUIET_SHORTEST_MS = 10_000;

/** How many of the latest gaps between frames are weighed. */
const GAPS_WEIGHED = 3;

function remember(series: number[], value: number, cap = HISTORY_LENGTH) {
  series.push(Number.isFinite(value) ? value : 0);
  if (series.length > cap) series.splice(0, series.length - cap);
}

function rememberNullable(
  series: Array<number | null>,
  value: number | null | undefined,
  cap = LONG_HISTORY_LENGTH,
) {
  series.push(typeof value === "number" && Number.isFinite(value) ? value : null);
  if (series.length > cap) series.splice(0, series.length - cap);
}

function tailFinite(source: Array<number | null | undefined> | undefined, cap: number): number[] {
  if (!Array.isArray(source) || source.length === 0) return [];
  const slice = source.length > cap ? source.slice(source.length - cap) : source;
  return slice.map((value) => (typeof value === "number" && Number.isFinite(value) ? value : 0));
}

function tailNullable(
  source: Array<number | null | undefined> | undefined,
  cap: number,
): Array<number | null> {
  if (!Array.isArray(source) || source.length === 0) return [];
  const slice = source.length > cap ? source.slice(source.length - cap) : source;
  return slice.map((value) =>
    typeof value === "number" && Number.isFinite(value) ? value : null,
  );
}

/** While the dashboard has had no data yet, says on the loading overlay
 *  how far it has got (and takes down an error shown before). */
function progress(message: string) {
  const loader = useLoadingStore();
  if (loader.loaded) return;
  loader.toggle(false);
  loader.setMessage(message);
}

/** While the dashboard has had no data yet, says on the loading overlay
 *  that /system couldn't be read. */
function unreachable() {
  const loader = useLoadingStore();
  if (!loader.loaded) loader.setError("Unable to reach the system monitor. Trying again...");
}

function isUnauthorized(error: unknown): boolean {
  return (
    typeof error === "object" &&
    error !== null &&
    (error as { response?: { status?: number } }).response?.status === 401
  );
}

/** Asks the collector for the one-time id that opens the live feed
 *  (POST /worker). Throws if there is no such answer. */
async function newWorker(): Promise<string> {
  const response = await fetch(config.api.urls.worker, {
    method: "POST",
    credentials: "same-origin",
    body: JSON.stringify({ connection: "monitor" }),
  });
  if (response.status === 401) {
    useAuthStore().requireAuth();
    throw new Error("auth required");
  }
  if (!response.ok) throw new Error(`POST /worker answered ${response.status}`);
  const worker = await response.json();
  if (typeof worker?.id !== "string" || worker.id === "") {
    throw new Error("POST /worker gave no worker id");
  }
  return worker.id;
}

// The process legend and rank chart share the shades in reading order.
const PROCESS_SHADES = [
  "#a78bfa", "#8470b6", "#c6b8e8", "#68578f", "#a39ab3",
  "#887f93", "#7c5bc6", "#d7c9f1", "#a89bbf", "#665c76",
];

export const useSystemStore = defineStore("system", {
  state: () => ({
    data: { disks: [] } as unknown as SystemResponse,
    realtime: <RealtimeSystemResponse>{
      cpu: {
        freq: 0,
        temp: 0,
        usage: 0,
        cores: 0,
      },
      gpu: null,
      gpus: [],
      mem: {
        total: 0,
        used: 0,
        free: 0,
        percent: 0,
      },
      disk: {
        total: 0,
        used: 0,
        free: 0,
        percent: 0,
      },
      disks: [],
      network: {
        rx_bytes_per_sec: 0,
        tx_bytes_per_sec: 0,
      },
      network_interfaces: [],
      pressure: null,
      battery: null,
      disk_io: {
        read_bytes_per_sec: 0,
        write_bytes_per_sec: 0,
        read_iops: 0,
        write_iops: 0,
      },
      uptime: null,
      processes: [],
      processes_by_cpu: [],
      processes_by_gpu: [],
    },
    // The last minute of live readings, oldest first, for sparklines.
    // Kept here rather than in a chart so it survives a change of view.
    history: {
      cpu: [] as number[],
      gpu: [] as number[],
      mem: [] as number[],
      diskIo: [] as number[],
      // Each shown disk's own reads and writes, by its mount point.
      disks: {} as Record<string, number[]>,
      rx: [] as number[],
      tx: [] as number[],
    },
    // Up to 15 minutes of timestamped readings for hydrating and zooming
    // the full dashboard's live charts. Kept non-reactive via markRaw so
    // per-tick appends allocate zero reactive proxy/computed work.
    longHistory: markRaw({
      tsMs: [] as number[],
      cpu: [] as number[],
      cpuTemp: [] as Array<number | null>,
      gpu: [] as Array<number | null>,
      gpuTemp: [] as Array<number | null>,
      memPercent: [] as number[],
      memUsed: [] as number[],
      diskRead: [] as number[],
      diskWrite: [] as number[],
      diskReadIops: [] as number[],
      diskWriteIops: [] as number[],
      rx: [] as number[],
      tx: [] as number[],
    }),
    // Bumped each time ``seedHistory`` hydrates from ``GET /history`` so
    // live charts re-seed once without rebuilding on every live tick.
    historySeeded: 0,
    // Whether history has been hydrated for the current live session so
    // repeated reconnect retries do not re-fetch /history while offline.
    historyHydrated: false,
    // The live feed's socket, while there is one.
    connection: <WebSocket | null>null,
    // The mode chosen with the navbar's switch: "websocket" (live) or
    // "http" (static). Kept in the browser, so the page opens in it again.
    connectionType: <ConnectionTypes | null>null,
    // Frames are arriving over the live feed.
    live: false,
    // The collector couldn't be reached on the last try: the live feed
    // failed or was lost and no frame has come since, or (static) the last
    // read of /system failed.
    failed: false,
    // ``connect`` has started the current mode and ``stop`` hasn't ended it.
    running: false,
    // Static mode's timer for reading /system again.
    poll: <ReturnType<typeof setInterval> | null>null,
    // The live feed's next try, while it waits for it.
    retry: <ReturnType<typeof setTimeout> | null>null,
    retryDelay: RETRY_FIRST_MS,
    // The live feed's wait for its next frame: when it runs out, the
    // feed is taken as lost.
    overdue: <ReturnType<typeof setTimeout> | null>null,
    // The latest gaps between the feed's frames, in ms, newest last: how
    // often the collector sends one, which the page isn't told.
    frameGaps: [] as number[],
    // Counts every start and stop, so that an answer arriving for an
    // earlier try, from before the mode was changed, is dropped.
    attempt: 0,
  }),
  getters: {
    usageThresholds: (state) =>
      (state.live ? state.realtime.usage_thresholds : undefined) ?? state.data.usage_thresholds,
    tempThresholds: (state) =>
      (state.live ? state.realtime.temp_thresholds : undefined) ?? state.data.temp_thresholds,
    /** What the navbar's chip shows. */
    status: (state): ConnectionStatus => {
      if (state.connectionType === "http") return state.failed ? "offline" : "static";
      if (state.live) return "live";
      return state.failed ? "reconnecting" : "connecting";
    },
  },
  actions: {
    /**
     * Starts the dashboard's data in the mode given, unless it is already
     * running in that mode (the dashboard asks each time it is shown).
     *
     * Live: reads /system, then opens the WebSocket feed (POST /worker,
     * then /connect?id=), and does all of that again after a wait whenever
     * the feed fails, is lost or goes quiet. Static: reads /system now and again every
     * ``config.services.pollInterval``.
     */
    connect({ websocket }: { websocket: boolean }) {
      if (useAuthStore().locked) return;
      const type: ConnectionTypes = websocket ? "websocket" : "http";
      if (this.running && this.connectionType === type) return;
      this.stop();
      this.connectionType = type;
      this.running = true;
      if (websocket) {
        void this.tryLive(this.attempt);
      } else {
        this.startPollingApi(config.services.pollInterval);
      }
    },
    /** Switches between live and static. */
    toggle() {
      this.connect({ websocket: this.connectionType !== "websocket" });
    },
    /**
     * Stops whichever mode is running: static mode's timer, the live feed
     * and any try at opening it again. Nothing more is asked of the
     * collector until ``connect`` is called.
     */
    stop() {
      this.attempt++;
      this.running = false;
      this.stopPollingApi();
      if (this.retry !== null) clearTimeout(this.retry);
      this.retry = null;
      this.retryDelay = RETRY_FIRST_MS;
      this.closeSocket();
      this.feedEnded();
      this.frameGaps = [];
      this.failed = false;
      this.historyHydrated = false;
    },
    /** Static mode: reads /system now, and again every ``interval``. */
    startPollingApi(interval: number = config.services.pollInterval) {
      const attempt = this.attempt;
      void this.readStatic(attempt);
      if (this.poll === null) {
        this.poll = setInterval(() => void this.readStatic(attempt), interval);
      }
    },
    stopPollingApi() {
      if (this.poll !== null) clearInterval(this.poll);
      this.poll = null;
    },
    /** Reads /system. Null if it couldn't be read. */
    async readSystem(): Promise<SystemResponse | null> {
      try {
        const { data } = await this.http.get<SystemResponse>("system");
        return data;
      } catch (error) {
        if (isUnauthorized(error)) useAuthStore().requireAuth();
        return null;
      }
    },
    /** Reads /history to hydrate sparklines and live charts. Null on older
     *  collectors or transient failures. */
    async readHistory(points: number = LONG_HISTORY_LENGTH): Promise<HistoryResponse | null> {
      try {
        const { data } = await this.http.get<HistoryResponse>("history", { params: { points } });
        if (!data || !data.points || !Array.isArray(data.points.ts_ms)) return null;
        return data;
      } catch (error) {
        if (isUnauthorized(error)) useAuthStore().requireAuth();
        return null;
      }
    },
    async hydrateHistory(attempt: number) {
      const payload = await this.readHistory();
      if (attempt !== this.attempt || !payload || payload.points.ts_ms.length === 0) return;
      this.seedHistory(payload);
    },
    /** Hydrates the sparkline and long-range chart buffers from /history,
     *  shifting collector timestamps into browser wall-clock time and keeping
     *  any fresher live frames that arrived while the request was in flight. */
    seedHistory(payload: HistoryResponse) {
      const p = payload.points;
      if (!p || !Array.isArray(p.ts_ms) || p.ts_ms.length === 0) return;

      const rawTs = tailFinite(p.ts_ms, LONG_HISTORY_LENGTH);
      const len = rawTs.length;
      const now = Date.now();
      const serverNow =
        typeof payload.now_ms === "number" && Number.isFinite(payload.now_ms) && payload.now_ms > 0
          ? payload.now_ms
          : rawTs[len - 1];
      const offset = now - serverNow;
      const tsMs = rawTs.map((t) => Math.round(t + offset));
      const align = (src: Array<number | null | undefined> | undefined): number[] => {
        const values = tailFinite(src, len);
        while (values.length < len) values.unshift(0);
        return values;
      };
      const alignNullable = (
        src: Array<number | null | undefined> | undefined,
      ): Array<number | null> => {
        const values = tailNullable(src, len);
        while (values.length < len) values.unshift(null);
        return values;
      };

      const cpu = align(p.cpu);
      const cpuTemp = alignNullable(p.cpu_temp);
      const gpu = align(p.gpu);
      const gpuNullable = alignNullable(p.gpu);
      const gpuTemp = alignNullable(p.gpu_temp);
      const memPercent = align(p.mem_percent);
      const memUsed = align(p.mem_used);
      const diskRead = align(p.disk_read);
      const diskWrite = align(p.disk_write);
      const diskReadIops = align(p.disk_read_iops);
      const diskWriteIops = align(p.disk_write_iops);
      const rx = align(p.rx);
      const tx = align(p.tx);

      // Preserve any fresher live frames that arrived while /history was in flight.
      const prev = this.longHistory;
      const lastSeededTs = tsMs[tsMs.length - 1] ?? 0;
      for (let i = 0; i < prev.tsMs.length; i++) {
        if (prev.tsMs[i] > lastSeededTs) {
          remember(tsMs, prev.tsMs[i], LONG_HISTORY_LENGTH);
          remember(cpu, prev.cpu[i] ?? 0, LONG_HISTORY_LENGTH);
          rememberNullable(cpuTemp, prev.cpuTemp[i], LONG_HISTORY_LENGTH);
          rememberNullable(gpuNullable, prev.gpu[i], LONG_HISTORY_LENGTH);
          rememberNullable(gpuTemp, prev.gpuTemp[i], LONG_HISTORY_LENGTH);
          remember(memPercent, prev.memPercent[i] ?? 0, LONG_HISTORY_LENGTH);
          remember(memUsed, prev.memUsed[i] ?? 0, LONG_HISTORY_LENGTH);
          remember(diskRead, prev.diskRead[i] ?? 0, LONG_HISTORY_LENGTH);
          remember(diskWrite, prev.diskWrite[i] ?? 0, LONG_HISTORY_LENGTH);
          remember(diskReadIops, prev.diskReadIops[i] ?? 0, LONG_HISTORY_LENGTH);
          remember(diskWriteIops, prev.diskWriteIops[i] ?? 0, LONG_HISTORY_LENGTH);
          remember(rx, prev.rx[i] ?? 0, LONG_HISTORY_LENGTH);
          remember(tx, prev.tx[i] ?? 0, LONG_HISTORY_LENGTH);
        }
      }

      this.longHistory = markRaw({
        tsMs,
        cpu,
        cpuTemp,
        gpu: gpuNullable,
        gpuTemp,
        memPercent,
        memUsed,
        diskRead,
        diskWrite,
        diskReadIops,
        diskWriteIops,
        rx,
        tx,
      });

      const short = (arr: number[]) =>
        arr.length > HISTORY_LENGTH ? arr.slice(arr.length - HISTORY_LENGTH) : [...arr];
      const diskIoAll = diskRead.map((r, idx) => r + (diskWrite[idx] ?? 0));
      const disks: Record<string, number[]> = {};
      if (p.disks && typeof p.disks === "object") {
        for (const [mount, series] of Object.entries(p.disks)) {
          disks[mount] = tailFinite(series, HISTORY_LENGTH);
        }
      }

      this.history = {
        cpu: short(cpu),
        gpu: short(gpu),
        mem: short(memPercent),
        diskIo: short(diskIoAll),
        disks,
        rx: short(rx),
        tx: short(tx),
      };
      this.historyHydrated = true;
      this.historySeeded++;
    },
    /** One read of /system in static mode. */
    async readStatic(attempt: number) {
      const auth = useAuthStore();
      if (auth.locked) return;
      const loader = useLoadingStore();
      if (!loader.loaded && !loader.error) loader.setMessage("Connecting to system monitor...");
      const data = await this.readSystem();
      if (attempt !== this.attempt) return;
      if (auth.locked) return;
      this.failed = data === null;
      if (data === null) return unreachable();
      this.staticUpdate(data);
      loader.toggle(true);
    },
    /** One try at the live feed: /system, then a worker id, then the socket. */
    async tryLive(attempt: number) {
      const auth = useAuthStore();
      if (auth.locked) return;
      const loader = useLoadingStore();
      if (!loader.loaded && !loader.error) loader.setMessage("Connecting to system monitor...");
      const data = await this.readSystem();
      if (attempt !== this.attempt) return;
      if (auth.locked) return;
      if (data === null) {
        unreachable();
        return this.retryLive();
      }
      this.staticUpdate(data);

      progress("Opening websocket connection...");
      let id: string;
      try {
        id = await newWorker();
      } catch (error) {
        if (attempt !== this.attempt) return;
        if (auth.locked) return;
        console.log({ error });
        // The snapshot just read is shown while the feed is tried again.
        loader.toggle(true);
        return this.retryLive();
      }
      if (attempt !== this.attempt) return;
      this.openSocket(id, attempt);
    },
    /** Opens the live feed with the worker id given and follows it. */
    openSocket(id: string, attempt?: number) {
      const activeAttempt = attempt ?? this.attempt;
      const loader = useLoadingStore();
      let socket: WebSocket;
      try {
        socket = markRaw(new WebSocket(`${config.api.urls.websocket}?id=${id}`));
      } catch (error) {
        console.log({ error });
        loader.toggle(true);
        return this.retryLive();
      }
      this.connection = socket;
      // When this socket's last frame came, once one has.
      let lastFrame: number | null = null;

      socket.onopen = () => {
        progress("Websocket connected, loading dashboard...");
        // Hydrate history once per live connection (or after an outage),
        // never on repeated failed retry attempts.
        if (!this.historyHydrated) {
          void this.hydrateHistory(activeAttempt);
        }
        // The collector sends its first frame as soon as the feed opens.
        this.watchFeed(socket, QUIET_SHORTEST_MS, false);
      };
      socket.onmessage = (event) => {
        // Any frame, even one that can't be read, shows the link works.
        lastFrame = this.frameCame(socket, lastFrame);
        let parsed: unknown;
        try {
          parsed = JSON.parse(event.data);
        } catch (error) {
          console.log({ error });
          return;
        }
        if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
          console.log({ error: "unexpected websocket payload" });
          return;
        }
        this.liveUpdate(parsed as RealtimeSystemResponse);
        if (!this.live) {
          this.live = true;
          this.failed = false;
          // Working again: the next loss starts over with the shortest wait.
          this.retryDelay = RETRY_FIRST_MS;
          loader.toggle(true);
        }
      };
      // A socket that fails (refused, or turned away at the connection
      // limit) is closed too, so the close is where both are handled.
      socket.onclose = () => {
        if (this.connection !== socket) return;
        this.connection = null;
        console.log("websocket connection closed");
        // The /system snapshot is shown until frames arrive again.
        loader.toggle(true);
        this.retryLive();
      };
    },
    /**
     * A frame came over ``socket``, the one before it at ``previous``
     * (null for its first). Notes the gap between them and waits for the
     * next frame as long as the latest gaps say is enough. Gives the time
     * this one came.
     */
    frameCame(socket: WebSocket, previous: number | null): number {
      const now = Date.now();
      if (previous !== null) {
        this.frameGaps.push(Math.max(0, now - previous));
        if (this.frameGaps.length > GAPS_WEIGHED) this.frameGaps.shift();
      }
      this.unwatchFeed();
      // How often frames come isn't known until two have (the collector
      // may send one a second or one an hour), so until then nothing is
      // waited for.
      if (this.frameGaps.length === 0) return now;
      const wait = Math.max(QUIET_SHORTEST_MS, QUIET_GAPS * Math.max(...this.frameGaps));
      // A socket's first frame waits on gaps an earlier socket saw.
      this.watchFeed(socket, wait, previous === null);
      return now;
    },
    /**
     * Takes the live feed over ``socket`` as lost if no frame comes within
     * ``wait``: it is closed and tried again. ``borrowed``: the wait came
     * from an earlier socket's gaps, which a longer push interval set
     * since may have outdated, so they are forgotten if it runs out.
     */
    watchFeed(socket: WebSocket, wait: number, borrowed: boolean) {
      this.unwatchFeed();
      this.overdue = setTimeout(() => {
        this.overdue = null;
        if (this.connection !== socket) return;
        if (borrowed) this.frameGaps = [];
        console.log("websocket feed went quiet");
        this.closeSocket();
        // As after a close: the /system snapshot is shown meanwhile.
        useLoadingStore().toggle(true);
        this.retryLive();
      }, wait);
    },
    /** Stops waiting for the live feed's next frame. */
    unwatchFeed() {
      if (this.overdue !== null) clearTimeout(this.overdue);
      this.overdue = null;
    },
    /**
     * The live feed failed or was lost: it is tried again after a wait
     * that doubles each time, up to ``RETRY_LONGEST_MS``. Each try reads
     * /system first, so the cards show its newer answers meanwhile.
     */
    retryLive() {
      if (this.live) {
        // After a real outage, re-hydrate once the next socket opens to fill the gap.
        this.historyHydrated = false;
      }
      this.feedEnded();
      this.failed = true;
      if (this.retry !== null) clearTimeout(this.retry);
      const delay = this.retryDelay;
      this.retryDelay = Math.min(delay * 2, RETRY_LONGEST_MS);
      const attempt = this.attempt;
      this.retry = setTimeout(() => {
        this.retry = null;
        void this.tryLive(attempt);
      }, delay);
    },
    /** The live feed has stopped giving readings. */
    feedEnded() {
      this.unwatchFeed();
      this.live = false;
      // The uptime is shown from the feed when it has one, else from
      // /system: the feed's last word mustn't hide /system's newer ones.
      this.realtime.uptime = null;
    },
    /** Closes the live feed's socket, with nothing to follow from it. */
    closeSocket() {
      const socket = this.connection;
      this.connection = null;
      if (socket === null) return;
      socket.onopen = null;
      socket.onmessage = null;
      socket.onerror = null;
      socket.onclose = null;
      socket.close();
    },
    staticUpdate(data: SystemResponse) {
      // Replace wholesale rather than deep-patching so fields omitted by
      // ``skip_serializing_if`` (battery, pressure, gpus, per_core, etc.)
      // never linger from an earlier static snapshot.
      this.data = data;
    },
    liveUpdate(realtime: RealtimeSystemResponse) {
      this.$patch({ realtime });
      this.realtime.usage_thresholds = realtime.usage_thresholds;
      this.realtime.temp_thresholds = realtime.temp_thresholds;
      this.realtime.gpu = realtime.gpu ?? null;
      this.realtime.processes = realtime.processes ?? [];
      this.realtime.processes_by_cpu = realtime.processes_by_cpu ?? [];
      this.realtime.processes_by_gpu = realtime.processes_by_gpu ?? [];
      this.realtime.disks = realtime.disks ?? [];
      this.realtime.gpus = realtime.gpus ?? [];
      this.realtime.network_interfaces = realtime.network_interfaces ?? [];
      this.realtime.pressure = realtime.pressure ?? null;
      this.realtime.battery = realtime.battery ?? null;
      if (this.realtime.cpu) this.realtime.cpu.per_core = realtime.cpu?.per_core ?? [];
      remember(this.history.cpu, realtime.cpu?.usage);
      remember(this.history.gpu, realtime.gpu?.usage ?? 0);
      remember(this.history.mem, realtime.mem?.percent);
      remember(
        this.history.diskIo,
        (realtime.disk_io?.read_bytes_per_sec ?? 0) + (realtime.disk_io?.write_bytes_per_sec ?? 0),
      );
      // A disk keeps its line while it is listed; one that is taken away
      // loses it, and starts again if it comes back.
      const shown = shownDisks(realtime.disks);
      const disks: Record<string, number[]> = {};
      for (const disk of shown) {
        const series = this.history.disks[disk.mountpoint] ?? [];
        remember(series, diskThroughput(disk, shown, realtime.disk_io) ?? 0);
        disks[disk.mountpoint] = series;
      }
      this.history.disks = disks;
      remember(this.history.rx, realtime.network?.rx_bytes_per_sec ?? 0);
      remember(this.history.tx, realtime.network?.tx_bytes_per_sec ?? 0);

      const lastTs =
        this.longHistory.tsMs.length > 0
          ? this.longHistory.tsMs[this.longHistory.tsMs.length - 1]
          : 0;
      const now = Math.max(Date.now(), lastTs);
      remember(this.longHistory.tsMs, now, LONG_HISTORY_LENGTH);
      remember(this.longHistory.cpu, realtime.cpu?.usage ?? 0, LONG_HISTORY_LENGTH);
      rememberNullable(
        this.longHistory.cpuTemp,
        realtime.cpu?.temp && realtime.cpu.temp > 0 ? realtime.cpu.temp : null,
        LONG_HISTORY_LENGTH,
      );
      rememberNullable(
        this.longHistory.gpu,
        realtime.gpu ? realtime.gpu.usage : null,
        LONG_HISTORY_LENGTH,
      );
      rememberNullable(
        this.longHistory.gpuTemp,
        realtime.gpu?.temp && realtime.gpu.temp > 0 ? realtime.gpu.temp : null,
        LONG_HISTORY_LENGTH,
      );
      remember(this.longHistory.memPercent, realtime.mem?.percent ?? 0, LONG_HISTORY_LENGTH);
      remember(this.longHistory.memUsed, realtime.mem?.used ?? 0, LONG_HISTORY_LENGTH);
      remember(
        this.longHistory.diskRead,
        realtime.disk_io?.read_bytes_per_sec ?? 0,
        LONG_HISTORY_LENGTH,
      );
      remember(
        this.longHistory.diskWrite,
        realtime.disk_io?.write_bytes_per_sec ?? 0,
        LONG_HISTORY_LENGTH,
      );
      remember(
        this.longHistory.diskReadIops,
        realtime.disk_io?.read_iops ?? 0,
        LONG_HISTORY_LENGTH,
      );
      remember(
        this.longHistory.diskWriteIops,
        realtime.disk_io?.write_iops ?? 0,
        LONG_HISTORY_LENGTH,
      );
      remember(
        this.longHistory.rx,
        realtime.network?.rx_bytes_per_sec ?? 0,
        LONG_HISTORY_LENGTH,
      );
      remember(
        this.longHistory.tx,
        realtime.network?.tx_bytes_per_sec ?? 0,
        LONG_HISTORY_LENGTH,
      );
    },
    setConnectionType(type: ConnectionTypes) {
      this.connectionType = type;
    },
    formatBarChartDataForSystem(
      series: Array<ProcessInformation>,
      key: ProcessMetric,
      divisor = 1,
    ) {
      const safeDivisor = divisor > 0 && Number.isFinite(divisor) ? divisor : 1;
      const response: Array<{ name: string; color: string; data: Array<number> }> = [];

      series.forEach((point) => {
        const raw = Number(point[key]);
        const value = Number.isFinite(raw) ? raw / safeDivisor : 0;
        const dp = response.find((dp) => {
          return dp.name === point.name;
        });

        if (dp) {
          dp.data[0] += value;
        } else {
          response.push({
            name: point.name,
            color: PROCESS_SHADES[response.length % PROCESS_SHADES.length],
            data: [value],
          });
        }
      });

      return response;
    },
    formatPieChartDataForProcesses(
      series: Array<ProcessInformation>,
      key: ProcessMetric = "mem",
      divisor = 1,
    ) {
      const safeDivisor = divisor > 0 && Number.isFinite(divisor) ? divisor : 1;
      const response: Array<{ name: string; color: string; y: number }> = [];
      series.forEach((point) => {
        const raw = Number(point[key]);
        const value = Number.isFinite(raw) ? raw / safeDivisor : 0;
        const dp = response.find((dp) => {
          return dp.name === point.name;
        });

        if (dp) {
          dp.y += value;
        } else {
          response.push({
            name: point.name,
            color: PROCESS_SHADES[response.length % PROCESS_SHADES.length],
            y: value,
          });
        }
      });

      return response;
    },
  },
  persist: {
    storage: localStorage,
    pick: ["connectionType"],
  },
});
