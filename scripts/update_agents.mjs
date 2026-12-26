// Maintainer command: node scripts/update_agents.mjs (Node 22.13+ and tar).
// To update, review https://github.com/openclaw/acpx, change the version and
// integrity from "npm view acpx@VERSION dist.integrity", then review the JSON diff.
// The CLI embeds this catalog. Builds and checks never download the registry.
/*
MIT License

Copyright (c) 2025 OpenClaw Team

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
*/
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const version = "0.27.4";
const integrity = "sha512-nQ6rkhunQaicFc4tK9emAPF8m2zcQKfRw3eFG0HSdlsZB2ZxVM4Yi4Tpcra+J3fCXVLrHI2nPuY86Id4bJEdAg==";
const destination = new URL("../crates/strato_cli/src/acpx.json", import.meta.url);

// The published agent-registry bundle only uses Node built-ins. Verify the
// complete tarball before extraction and skip npm installation and lifecycle hooks.
const response = await fetch(`https://registry.npmjs.org/acpx/-/acpx-${version}.tgz`);
if (!response.ok) throw new Error(`Registry returned HTTP ${response.status}`);
const input = Buffer.from(await response.arrayBuffer());
assert.equal("sha512-" + createHash("sha512").update(input).digest("base64"), integrity);
const cwd = await mkdtemp(join(tmpdir(), "strato-acpx-"));
try {
  execFileSync("tar", ["-xzf", "-"], { cwd, input });
  const entry = pathToFileURL(join(cwd, "package", "dist", "agent-registry.js"));
  const { createAgentRegistry } = await import(entry);

  // Simulate a complete PATH. The upstream inspector omits package-only
  // launchers and checks additional prerequisites through the same resolver.
  const commands = new Set();
  const registry = createAgentRegistry({
    resolveExecutable(command) {
      commands.add(command);
      return command;
    },
  });
  const agents = [];
  for (const id of registry.list()) {
    if (id === "antigravity") continue; // Different commands on each host OS.
    commands.clear();
    const agent = registry.inspect(id);
    if (!agent) continue;
    assert.equal(agent.launch.kind, "installed", id);
    const [bin, ...args] = agent.launch.argv;
    assert(commands.delete(bin), id);
    for (const command of [bin, ...commands]) {
      assert.match(command, /^[a-zA-Z0-9][a-zA-Z0-9._-]*$/);
    }
    agents.push({ name: agent.name, bin, args, requires: [...commands] });
  }
  assert(agents.length > 0);
  await writeFile(destination, JSON.stringify(agents, null, 2) + "\n");
  console.log(`Generated ${agents.length} portable launch profiles from acpx ${version}`);
} finally {
  await rm(cwd, { recursive: true, force: true });
}
