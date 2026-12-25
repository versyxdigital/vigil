import { readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { findIconDefinition, type IconName } from "@fortawesome/fontawesome-svg-core";
import "../icons";

function collectSourceFiles(dir: string): string[] {
  const files: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === "__tests__") continue;
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      files.push(...collectSourceFiles(full));
    } else if (entry.name.endsWith(".vue") || entry.name.endsWith(".ts")) {
      files.push(full);
    }
  }
  return files;
}

describe("icons registry", () => {
  const srcRoot = resolve(__dirname, "../..");
  const iconsFile = resolve(srcRoot, "utilities", "icons.ts");

  it("registers every referenced icon with no raw <i> tags or unsupported prefixes", () => {
    const files = collectSourceFiles(srcRoot);
    const referenced = new Set<string>();
    const rawIconTag = /<i\b[^>]*class="[^"]*\bfa-/;
    const unsupportedPrefix = /\b(?:fa-regular|fa-brands)\b|\[\s*['"](?:fas|far|fab)['"]|fa-solid\s+fa-\$\{/;
    const solidPattern = /fa-solid\s+fa-([a-z0-9-]+)/g;

    const rawTagHits: string[] = [];
    const unsupportedHits: string[] = [];

    for (const file of files) {
      if (resolve(file) === iconsFile) continue;
      const content = readFileSync(file, "utf8");
      if (rawIconTag.test(content)) rawTagHits.push(file);
      if (unsupportedPrefix.test(content)) unsupportedHits.push(file);
      for (const match of content.matchAll(solidPattern)) {
        referenced.add(match[1]);
      }
    }

    expect(rawTagHits).toEqual([]);
    expect(unsupportedHits).toEqual([]);
    expect(referenced.size).toBeGreaterThan(0);

    const missing: string[] = [];
    const canonicalReferenced = new Set<string>();
    for (const name of referenced) {
      const def = findIconDefinition({ prefix: "fas", iconName: name as IconName });
      if (!def) {
        missing.push(name);
      } else {
        canonicalReferenced.add(def.iconName);
      }
    }
    expect(missing).toEqual([]);

    // Bidirectional guard: every icon registered in utilities/icons.ts must be
    // referenced somewhere in web/src so unused icons cannot silently accumulate.
    const iconsSource = readFileSync(iconsFile, "utf8");
    const registeredSymbols = new Set(
      [...iconsSource.matchAll(/\bfa([A-Z][A-Za-z0-9]*)\b/g)].map((m) => m[1]),
    );
    const unusedRegistered: string[] = [];
    for (const camel of registeredSymbols) {
      const kebab = camel.replace(/([a-z0-9])([A-Z])/g, "$1-$2").toLowerCase();
      const def = findIconDefinition({ prefix: "fas", iconName: kebab as IconName });
      expect(def, `fa${camel} should resolve in the Font Awesome library`).toBeDefined();
      if (def && !canonicalReferenced.has(def.iconName)) {
        unusedRegistered.push(`fa${camel}`);
      }
    }
    expect(unusedRegistered).toEqual([]);
  });

  it("registers the custom fa-gpu-card icon", () => {
    expect(
      findIconDefinition({ prefix: "fas", iconName: "gpu-card" as IconName }),
    ).toBeDefined();
  });
});
