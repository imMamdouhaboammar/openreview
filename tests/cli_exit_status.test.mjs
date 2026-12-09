// Regression tests for issue #23: the npm CLI wrapper must not report
// success when a launched child dies by signal or cannot be spawned.
// Run: node --test tests/cli_exit_status.test.mjs
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), '..');
const realCli = join(repoRoot, 'bin', 'cli.js');

// Fake child whose behavior is selected by OPENREVIEW_TEST_CHILD_MODE.
const FAKE_CHILD = `#!/bin/sh
case "$OPENREVIEW_TEST_CHILD_MODE" in
  sigterm) kill -TERM $$ ;;
  sigkill) kill -KILL $$ ;;
  fail7) exit 7 ;;
  *) exit 0 ;;
esac
`;

function makeSandbox({ native = false, cargo = false } = {}) {
  const root = mkdtempSync(join(tmpdir(), 'openreview-cli-test-'));
  const binDir = join(root, 'bin');
  const fakeBin = join(root, 'fakebin');
  mkdirSync(binDir, { recursive: true });
  mkdirSync(fakeBin, { recursive: true });
  const cli = join(binDir, 'cli.js');
  copyFileSync(realCli, cli);
  if (native) {
    const fake = join(binDir, 'openreview');
    writeFileSync(fake, FAKE_CHILD);
    chmodSync(fake, 0o755);
  }
  if (cargo) writeFileSync(join(root, 'Cargo.toml'), '[package]\nname = "fake"\n');
  for (const name of ['npx', 'cargo']) {
    const fake = join(fakeBin, name);
    writeFileSync(fake, FAKE_CHILD);
    chmodSync(fake, 0o755);
  }
  return { root, cli, fakeBin };
}

function runWrapper(sandbox, args, mode, pathOverride) {
  const env = {
    ...process.env,
    HOME: sandbox.root, // keep findBinary() away from the real ~/.cargo/bin
    OPENREVIEW_TEST_CHILD_MODE: mode,
    PATH: pathOverride ?? `${sandbox.fakeBin}:${process.env.PATH}`,
  };
  return spawnSync(process.execPath, [sandbox.cli, ...args], { env, timeout: 20000 });
}

function assertNonZero(result, label) {
  assert.equal(result.error, undefined, `${label}: wrapper spawn failed: ${result.error}`);
  const diedBySignal = result.status === null && result.signal !== null;
  assert.ok(
    diedBySignal || result.status !== 0,
    `${label}: expected nonzero wrapper status, got status=${result.status} signal=${result.signal}`,
  );
}

test('native binary killed by SIGTERM makes the wrapper fail', () => {
  const s = makeSandbox({ native: true });
  assertNonZero(runWrapper(s, ['review'], 'sigterm'), 'native SIGTERM');
});

test('native binary killed by SIGKILL makes the wrapper fail', () => {
  const s = makeSandbox({ native: true });
  assertNonZero(runWrapper(s, ['review'], 'sigkill'), 'native SIGKILL');
});

test('native binary exit 0 and exit 7 stay distinguishable', () => {
  const s = makeSandbox({ native: true });
  assert.equal(runWrapper(s, ['review'], 'ok').status, 0);
  assert.equal(runWrapper(s, ['review'], 'fail7').status, 7);
});

test('non-executable native binary makes the wrapper fail', () => {
  const s = makeSandbox({ native: true });
  chmodSync(join(s.root, 'bin', 'openreview'), 0o644);
  assertNonZero(runWrapper(s, ['review'], 'ok'), 'native EACCES');
});

test('cargo fallback killed by SIGTERM makes the wrapper fail', () => {
  const s = makeSandbox({ cargo: true });
  assertNonZero(runWrapper(s, ['review'], 'sigterm'), 'cargo SIGTERM');
});

test('cargo fallback exit 7 is preserved', () => {
  const s = makeSandbox({ cargo: true });
  assert.equal(runWrapper(s, ['review'], 'fail7').status, 7);
});

test('missing cargo executable makes the wrapper fail', () => {
  const s = makeSandbox({ cargo: true });
  // PATH without cargo (and without the fakebin stand-in).
  assertNonZero(runWrapper(s, ['review'], 'ok', '/nonexistent-bin'), 'cargo ENOENT');
});

test('skills installer killed by SIGTERM makes the wrapper fail', () => {
  const s = makeSandbox();
  assertNonZero(runWrapper(s, ['skills', 'install'], 'sigterm'), 'skills SIGTERM');
});

test('skills installer exit 7 is preserved', () => {
  const s = makeSandbox();
  assert.equal(runWrapper(s, ['skills', 'install'], 'fail7').status, 7);
});
