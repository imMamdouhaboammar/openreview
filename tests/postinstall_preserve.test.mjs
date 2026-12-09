/** Regression tests for issue #40: offline postinstall fallback must not
 * overwrite locally customized skill files. Run: node --test tests/postinstall_preserve.test.mjs */
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, cpSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), '..');
const SKILLS = ['openreview-orchestrator', 'deep-digger', 'openreview'];

function makeFixture() {
  const base = mkdtempSync(join(tmpdir(), 'or40-'));
  const pkg = join(base, 'pkg');
  const home = join(base, 'home');
  mkdirSync(join(pkg, 'bin'), { recursive: true });
  cpSync(join(repoRoot, 'bin', 'postinstall.js'), join(pkg, 'bin', 'postinstall.js'));
  for (const skill of SKILLS) {
    mkdirSync(join(pkg, 'skills', skill), { recursive: true });
    writeFileSync(join(pkg, 'skills', skill, 'SKILL.md'), `bundled:${skill}\n`);
  }
  // Mocked failed registry runner: npx always exits non-zero, forcing the offline fallback.
  const fakeBin = join(base, 'fakebin');
  mkdirSync(fakeBin, { recursive: true });
  writeFileSync(join(fakeBin, 'npx'), '#!/bin/sh\nexit 1\n');
  chmodSync(join(fakeBin, 'npx'), 0o755);
  mkdirSync(join(home, '.claude'), { recursive: true });
  return { base, pkg, home, fakeBin };
}

function runPostinstall(fx, extraEnv = {}) {
  const res = spawnSync(process.execPath, [join(fx.pkg, 'bin', 'postinstall.js')], {
    encoding: 'utf-8',
    env: { ...process.env, HOME: fx.home, PATH: `${fx.fakeBin}:${process.env.PATH}`, ...extraEnv },
  });
  assert.equal(res.status, 0, res.stderr);
  return `${res.stdout}\n${res.stderr}`;
}

const destSkill = (fx, skill = 'openreview') =>
  join(fx.home, '.claude', 'skills', skill, 'SKILL.md');

test('fresh HOME installs bundled skills via offline fallback', () => {
  const fx = makeFixture();
  runPostinstall(fx);
  assert.equal(readFileSync(destSkill(fx), 'utf-8'), 'bundled:openreview\n');
  assert.equal(
    readFileSync(join(fx.home, '.agents', 'skills', 'deep-digger', 'SKILL.md'), 'utf-8'),
    'bundled:deep-digger\n',
  );
});

test('user-edited SKILL.md is preserved and the conflict is reported, deterministically', () => {
  const fx = makeFixture();
  runPostinstall(fx);
  writeFileSync(destSkill(fx), 'user-customized\n');
  const out1 = runPostinstall(fx);
  assert.equal(readFileSync(destSkill(fx), 'utf-8'), 'user-customized\n');
  assert.match(out1, /\[CONFLICT\].*openreview[/\\]SKILL\.md/);
  const out2 = runPostinstall(fx);
  assert.equal(readFileSync(destSkill(fx), 'utf-8'), 'user-customized\n');
  assert.match(out2, /\[CONFLICT\]/);
});

test('pre-existing unknown SKILL.md (no prior install) is preserved and reported', () => {
  const fx = makeFixture();
  mkdirSync(dirname(destSkill(fx)), { recursive: true });
  writeFileSync(destSkill(fx), 'user-customized\n');
  const out = runPostinstall(fx);
  assert.equal(readFileSync(destSkill(fx), 'utf-8'), 'user-customized\n');
  assert.match(out, /\[CONFLICT\]/);
});

test('unmodified managed files still receive bundled updates on rerun', () => {
  const fx = makeFixture();
  runPostinstall(fx);
  writeFileSync(join(fx.pkg, 'skills', 'openreview', 'SKILL.md'), 'bundled-v2\n');
  runPostinstall(fx);
  assert.equal(readFileSync(destSkill(fx), 'utf-8'), 'bundled-v2\n');
});

test('explicit OPENREVIEW_FORCE_SKILL_OVERWRITE=1 authorizes replacing a user edit', () => {
  const fx = makeFixture();
  runPostinstall(fx);
  writeFileSync(destSkill(fx), 'user-customized\n');
  runPostinstall(fx, { OPENREVIEW_FORCE_SKILL_OVERWRITE: '1' });
  assert.equal(readFileSync(destSkill(fx), 'utf-8'), 'bundled:openreview\n');
});
