<script setup lang="ts">
import { ref, computed, watch, type Ref } from "vue";
import { sizeText } from "@/utilities/format-size";

function sortRows<T extends Record<string, unknown>>(
  rows: T[],
  key: string | undefined,
  order: "asc" | "desc",
): T[] {
  if (!key || rows.length <= 1) return rows.slice();
  const dir = order === "asc" ? 1 : -1;
  return rows.slice().sort((a, b) => {
    const av = a?.[key];
    const bv = b?.[key];
    if (av === bv) return 0;
    const aNull = av === null || av === undefined;
    const bNull = bv === null || bv === undefined;
    if (aNull !== bNull) return aNull ? dir : -dir;
    if (typeof av === "number" && typeof bv === "number") {
      if (Number.isNaN(av) !== Number.isNaN(bv)) return Number.isNaN(av) ? dir : -dir;
      return (av - bv) * dir;
    }
    if (av! < bv!) return -dir;
    if (av! > bv!) return dir;
    return 0;
  });
}

const props = defineProps<{
  type: string;
  data: any;
  nested?: boolean;
  sortKey?: string;
  sortOrder?: string;
  excludeColumns?: Array<string>;
}>();

// Resource columns sort largest first when switched to; identifiers and names
// start ascending. Pressing the active column flips its direction.
const DESC_FIRST_COLUMNS = new Set(["mem", "cpu", "gpu", "count"]);

// The column and direction the rows are sorted by: the caller's to begin
// with, then the user's, from the headers. They stay as new data comes in,
// so a live reading doesn't undo a sort the user chose.
const tableSortKey = ref(props.sortKey ?? "mem");
const tableSortOrder: Ref<"asc" | "desc"> = ref(props.sortOrder === "asc" ? "asc" : "desc");

watch(
  () => props.sortKey,
  (next) => {
    if (!next) return;
    tableSortKey.value = next;
    tableSortOrder.value = DESC_FIRST_COLUMNS.has(next) ? "desc" : "asc";
  },
);

// Effective sort column: falls back to ``sortKey`` or the first column when
// a previously selected optional column (such as ``gpu``) disappears.
const effectiveSortKey = computed(() => {
  if (headers.value.length === 0 || headers.value.includes(tableSortKey.value)) {
    return tableSortKey.value;
  }
  if (props.sortKey && headers.value.includes(props.sortKey)) {
    return props.sortKey;
  }
  return headers.value[0];
});

// The rows as shown: the data given, in that order. A nested table is a
// single object, one row, with nothing to sort.
const tableData = computed(() =>
  props.nested
    ? props.data
    : sortRows(props.data ?? [], effectiveSortKey.value, tableSortOrder.value),
);

// Process memory (``mem``) arrives in MiB; show it in MiB / GiB / TiB.
const formatCell = (key: string, value: unknown) => {
  if (key === "mem" && isNumeric(value)) return sizeText(Number(value), "MiB");
  if (key === "count") return value ?? 1;
  return value ?? "";
};

const formatHeader = (header: string) => {
  header = header.charAt(0).toUpperCase() + header.slice(1);
  return header.replace(/_/g, " ");
};

const isNumeric = (value: unknown): boolean => {
  if (typeof value === "number") return Number.isFinite(value);
  if (typeof value === "string" && value.trim() !== "")
    return Number.isFinite(Number(value));
  return false;
};

const getFilteredHeaders = (headers: string[]) => {
  if (props.excludeColumns && props.excludeColumns.length > 0) {
    return headers.filter((header) => !props.excludeColumns?.includes(header));
  }
  return headers;
};

// The columns: the nested object's keys, or the ordered union of keys across
// every row so an optional column (like ``gpu``) stays aligned under its
// header. None when there are no rows yet.
const headers = computed(() => {
  if (props.nested) {
    return getFilteredHeaders(Object.keys(props.data ?? {}));
  }
  const seen = new Set<string>();
  for (const row of props.data ?? []) {
    if (row && typeof row === "object") {
      for (const key of Object.keys(row)) seen.add(key);
    }
  }
  return getFilteredHeaders([...seen]);
});

const changeOrder = (key: string) => {
  if (tableSortKey.value === key) {
    tableSortOrder.value = tableSortOrder.value === "asc" ? "desc" : "asc";
  } else {
    tableSortKey.value = key;
    tableSortOrder.value = DESC_FIRST_COLUMNS.has(key) ? "desc" : "asc";
  }
};

const transpose = () => {
  const response: Array<{ header: string; value: string }> = [];

  for (const key in props.data) {
    let value = props.data[key];

    if (Number.isInteger(value)) {
      value = parseFloat(props.data[key]).toFixed(2);
    }

    response.push({
      header: formatHeader(key),
      value,
    });
  }

  return response;
};

const verticalData = computed(() => {
  const data = transpose();
  return sortRows(data, props.sortKey, tableSortOrder.value);
});
</script>

<template>
  <table
    v-if="type === 'vertical'"
    class="data-table table table-sm table-borderless table-responsive"
  >
    <tr v-for="(content, key) in verticalData" :key="key">
      <th>{{ content.header }}</th>
      <td :class="{ mono: isNumeric(content.value) }">{{ content.value }}</td>
    </tr>
  </table>

  <table
    v-else
    class="data-table table table-sm table-striped table-responsive-sm"
  >
    <thead>
      <tr>
        <th
          class="cursor-pointer"
          v-for="(header, key) in headers"
          :key="key"
          @click="changeOrder(header)"
        >
          <span class="me-1 indicators">
            <font-awesome-icon
              v-if="tableSortOrder === 'asc' && effectiveSortKey === header"
              :class="{ active: effectiveSortKey === header }"
              icon="fa-solid fa-caret-up"
            />
            <font-awesome-icon
              v-else
              :class="{ active: effectiveSortKey === header }"
              icon="fa-solid fa-caret-down"
            />
          </span>
          {{ formatHeader(header) }}
        </th>
      </tr>
    </thead>
    <tbody v-if="nested">
      <tr>
        <td
          v-for="(object, key) in headers"
          :key="key"
          :class="{ mono: isNumeric(tableData[object]) }"
        >
          {{ tableData[object] }}
        </td>
      </tr>
    </tbody>
    <tbody v-else>
      <tr v-for="(object, key) in tableData" :key="key">
        <td
          v-for="column in headers"
          :key="column"
          :class="{ mono: isNumeric(object[column]) }"
        >
          {{ formatCell(column, object[column]) }}
        </td>
      </tr>
    </tbody>
  </table>
</template>

<style scoped>
/* Brand-aligned data table.
   Reuses Vigil tokens (--bg-*, --text-*, --border-*, --fs-*) from the global
   theme stylesheets; falls back to sensible light-mode values when tokens
   aren't defined. Spacing follows Bootstrap's table-sm rhythm — keep as-is. */
.data-table {
  --bs-table-bg: transparent;
  --bs-table-color: var(--text-primary);
  --bs-table-striped-bg: var(--bg-elevated);
  --bs-table-striped-color: var(--text-primary);
  --bs-table-border-color: var(--border-subtle);

  margin-bottom: 0;
  font-family: "Lato", system-ui, -apple-system, "Segoe UI", sans-serif;
  font-size: var(--fs-body);
  color: var(--text-primary);
  border-collapse: separate;
  border-spacing: 0;
}

.data-table thead th {
  font-family: "IBM Plex Sans", "Inter", system-ui, sans-serif;
  font-size: var(--fs-micro);
  font-weight: 600;
  letter-spacing: 0.16em;
  text-transform: uppercase;
  color: var(--text-muted);
  background: transparent;
  border-bottom: 1px solid var(--border-accent);
  white-space: nowrap;
  user-select: none;
  vertical-align: middle;
}

.data-table thead th.cursor-pointer {
  transition: color 0.15s ease;
}
.data-table thead th.cursor-pointer:hover {
  color: var(--accent-ink);
}

.data-table thead th .indicators {
  display: inline-block;
  width: 0.7em;
  color: var(--text-dim);
  opacity: 0.45;
  transition: color 0.15s ease, opacity 0.15s ease;
}
.data-table thead th .indicators .active {
  color: var(--accent-ink);
  opacity: 1;
}

.data-table tbody td {
  vertical-align: middle;
  border-bottom: 1px solid
    var(--border-subtle);
  color: var(--text-primary);
}
.data-table tbody tr:last-child td {
  border-bottom: none;
}

.data-table tbody tr {
  transition: background 0.12s ease;
}
.data-table tbody tr:hover td {
  background: var(--accent-muted);
  color: var(--text-primary);
}

/* Numeric cells: IBM Plex Mono with tabular figures (brand rule #6) */
.data-table td.mono {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas,
    monospace;
  font-variant-numeric: tabular-nums;
  font-feature-settings: "tnum";
  font-size: var(--fs-caption);
  color: var(--text-secondary);
  white-space: nowrap;
}

/* Vertical (key/value) variant — header column reads as an eyebrow label */
.data-table.table-borderless th {
  font-family: "IBM Plex Sans", "Inter", system-ui, sans-serif;
  font-size: var(--fs-micro);
  font-weight: 600;
  letter-spacing: 0.16em;
  text-transform: uppercase;
  color: var(--text-muted);
  border: none;
  white-space: nowrap;
  width: 1%;
  padding-right: 1rem;
}
.data-table.table-borderless td {
  border: none;
}
</style>
