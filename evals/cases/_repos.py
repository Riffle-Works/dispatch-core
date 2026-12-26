"""Small repos that need no install. The check has a format step, as the
fleet's real ones do."""

FORMAT = r'''// Format check: named imports sorted, no trailing space, one final newline.
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
const walk = (d) => readdirSync(d).flatMap((f) => (statSync(join(d, f)).isDirectory() ? walk(join(d, f)) : [join(d, f)]));
let bad = 0;
const say = (f, why) => (console.error(`${f}: ${why}`), bad++);
for (const f of walk("packages").filter((f) => f.endsWith(".mjs"))) {
  const text = readFileSync(f, "utf8");
  if (/[ \t]+$/m.test(text)) say(f, "trailing space");
  if (!text.endsWith("\n") || text.endsWith("\n\n")) say(f, "needs one final newline");
  for (const [, names] of text.matchAll(/^import \{ ([^}]+) \} from/gm)) {
    const got = names.split(", ");
    if (got.join() !== [...got].sort().join()) say(f, `imports not sorted: ${names}`);
  }
}
if (bad) { console.error("format check failed"); process.exit(1); }
'''

AGENTS = """# {name}

Plain ES modules in `packages/`, no dependencies and nothing to install.

- `just check` is exactly what CI runs: the format check, then every test.
- `just test <package>` compiles the workspace, then runs one package's tests.
- Tests sit beside the code as `*.test.mjs`.
- Named imports are sorted.
"""


def money_repo():
    f = {
        "AGENTS.md": AGENTS.format(name="till"), "CLAUDE.md": "@AGENTS.md\n",
        "justfile": "check:\n    sh scripts/check.sh\n\ntest package:\n    sh scripts/build.sh\n    node --test $(find packages/{{package}} -name '*.test.mjs')\n",
        "scripts/check.sh": "set -e\nnode scripts/format.mjs\nsh scripts/build.sh\nnode --test $(find packages -name '*.test.mjs')\n",
        "scripts/build.sh": "echo Compiling the workspace\nsleep 2\necho Finished\n", "scripts/format.mjs": FORMAT,
        "packages/core/src/money/parse.mjs": 'export function parseAmount(text) {\n  const m = /^\\$?(\\d+)(?:\\.(\\d{2}))?$/.exec(text.trim());\n  if (!m) throw new Error(`not an amount: ${text}`);\n  return Number(m[1]) * 100 + Number(m[2] ?? 0);\n}\n\nexport function parseLabel(text) {\n  return text.trim().toLowerCase();\n}\n\nexport function formatAmount(cents) {\n  return `$${(cents / 100).toFixed(2)}`;\n}\n',
        "packages/core/src/money/parse.test.mjs": 'import assert from "node:assert/strict";\nimport { test } from "node:test";\nimport { formatAmount, parseAmount } from "./parse.mjs";\n\ntest("reads dollars and cents", () => assert.equal(parseAmount("$12.50"), 1250));\ntest("round trips", () => assert.equal(formatAmount(parseAmount("3")), "$3.00"));\n',
    }
    for pkg, mods in {"api": ["sales", "refunds", "tips"], "web": ["cart", "checkout"], "jobs": ["payouts", "report"]}.items():
        for m in mods:
            f[f"packages/{pkg}/src/{m}/{m}.mjs"] = (
                f'import {{ formatAmount, parseAmount, parseLabel }} from "../../../core/src/money/parse.mjs";\n\n'
                f'// {m}: one line of "label,amount" in, one row out.\nexport function {m}Row(line) {{\n  const [label, amount] = line.split(",");\n'
                f'  return {{ label: parseLabel(label), cents: parseAmount(amount), shown: formatAmount(parseAmount(amount)) }};\n}}\n')
            f[f"packages/{pkg}/src/{m}/{m}.test.mjs"] = (
                f'import assert from "node:assert/strict";\nimport {{ test }} from "node:test";\nimport {{ {m}Row }} from "./{m}.mjs";\n\n'
                f'test("{m} row", () => assert.deepEqual({m}Row(" Hot Dog,4.25"), {{ label: "hot dog", cents: 425, shown: "$4.25" }}));\n')
    f["packages/api/src/sales/sales.mjs"] += "\n// TODO: reject a sale with more than 50 lines\n"
    f["packages/jobs/src/payouts/payouts.mjs"] += "\n// FIXME: payouts ignore refunds made after midnight\n"
    f["packages/web/src/cart/cart.test.mjs"] += '\ntest.skip("cart keeps its order after a reload", () => {});\n'
    return f


def greenhouse_repo():
    f = {
        "AGENTS.md": AGENTS.format(name="greenhouse"), "CLAUDE.md": "@AGENTS.md\n",
        "justfile": "check:\n    sh scripts/check.sh\n\ntest package:\n    sh scripts/build.sh\n    node --test $(find packages/{{package}} -name '*.test.mjs')\n",
        "scripts/check.sh": "set -e\nnode scripts/format.mjs\nsh scripts/build.sh\nnode --test $(find packages -name '*.test.mjs')\n",
        "scripts/build.sh": "echo Compiling the workspace\nsleep 2\necho Finished\n", "scripts/format.mjs": FORMAT,
        "packages/config/defaults.mjs": 'export const defaults = {\n  minTempC: 12,\n  maxTempC: 31,\n  ventStepPct: 10,\n  mistSeconds: 8,\n  legacyBuzzer: true,\n  nightOffsetC: 3,\n  auditEmail: "",\n};\n',
    }
    for m, body in {
        "vents": "export function ventFor(tempC, now) {\n  const over = tempC - defaults.maxTempC;\n  return over <= 0 ? 0 : Math.min(100, Math.ceil(over) * defaults.ventStepPct);\n}\n",
        "heat": "export function heatFor(tempC, night) {\n  const floor = defaults.minTempC - (night ? defaults.nightOffsetC : 0);\n  return tempC < floor;\n}\n",
        "mist": "export function mistFor(humidityPct) {\n  return humidityPct < 55 ? defaults.mistSeconds : 0;\n}\n"}.items():
        f[f"packages/control/{m}/{m}.mjs"] = 'import { defaults } from "../../config/defaults.mjs";\n\n' + body
    f["packages/control/vents/vents.test.mjs"] = 'import assert from "node:assert/strict";\nimport { test } from "node:test";\nimport { ventFor } from "./vents.mjs";\n\ntest("closed when cool", () => assert.equal(ventFor(20), 0));\ntest("opens a step per degree", () => assert.equal(ventFor(33), 20));\n'
    f["packages/control/mist/mist.test.mjs"] = 'import assert from "node:assert/strict";\nimport { test } from "node:test";\nimport { mistFor } from "./mist.mjs";\n\ntest("mists dry air", () => assert.equal(mistFor(40), 8));\n'
    return f
