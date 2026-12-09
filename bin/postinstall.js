#!/usr/bin/env node
/** @license MIT · OpenReview Postinstall */
import { spawnSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);
const rootDir = join(__dirname, '..');
const distSkillsDir = existsSync(join(__dirname, 'skills')) ? join(__dirname, 'skills') : join(rootDir, 'skills');

function installAgentSkills() {
  console.log('[OpenReview] Auto-installing agent skills...');

  // 1. Primary: Run npx / bunx skills add
  try {
    const isBun = typeof process.versions.bun !== 'undefined';
    const runner = isBun ? 'bunx' : 'npx';
    console.log(`[OpenReview] Executing ${runner} skills add imMamdouhaboammar/openreview...`);
    const res = spawnSync(runner, ['skills', 'add', 'imMamdouhaboammar/openreview'], {
      stdio: 'inherit',
      timeout: 20000,
    });
    if (res.status === 0) {
      console.log('  [PASS] Registered OpenReview skills via registry.');
      return;
    }
  } catch (_) {
    // Fall back to direct directory linking
  }

  // 2. Direct offline-first agent linking fallback
  if (!existsSync(distSkillsDir)) {
    return;
  }

  const home = homedir();
  const targetAgentDirs = [
    { name: 'Claude Code', path: join(home, '.claude', 'skills') },
    { name: 'Antigravity / Gemini CLI', path: join(home, '.gemini', 'config', 'skills') },
    { name: 'Codex / OpenCode', path: join(home, '.codex', 'skills') },
    { name: 'Universal Agent Kernel', path: join(home, '.agents', 'skills') },
  ];

  const skillNames = ['openreview-orchestrator', 'deep-digger', 'openreview'];

  for (const agent of targetAgentDirs) {
    try {
      if (existsSync(dirname(agent.path)) || agent.name === 'Universal Agent Kernel') {
        mkdirSync(agent.path, { recursive: true });
        for (const skill of skillNames) {
          const src = join(distSkillsDir, skill);
          const dest = join(agent.path, skill);
          if (existsSync(src)) {
            cpSync(src, dest, {
              recursive: true,
              filter: (p) => !p.includes('.git') && !p.includes('node_modules') && !p.includes('target'),
            });
          }
        }
        console.log(`  [PASS] Linked skills directly for ${agent.name}.`);
      }
    } catch (_) {
      // Continue safely
    }
  }
}

function compileNativeService() {
  if (!existsSync(join(rootDir, 'Cargo.toml'))) {
    return;
  }

  const cargoCheck = spawnSync('cargo', ['--version'], { stdio: 'pipe' });
  if (cargoCheck.status !== 0) {
    console.error('[OpenReview] Error: the native engine is compiled from source at install time and requires a Rust toolchain, but `cargo` was not found on PATH.');
    console.error('Install Rust from https://rustup.rs and then reinstall: npm install -g openreview-ai');
    process.exit(1);
  }

  console.log('[OpenReview] Compiling native Rust service binary (this can take a few minutes)...');
  // No spawn timeout: a cold release build legitimately exceeds any fixed cap.
  const build = spawnSync('cargo', ['build', '--release', '--locked'], {
    cwd: rootDir,
    stdio: 'inherit',
  });
  if (build.status !== 0) {
    console.error('[OpenReview] Error: native engine compilation failed; see the cargo output above.');
    console.error('Fix the toolchain issue and reinstall: npm install -g openreview-ai');
    process.exit(1);
  }
  console.log('  [PASS] Native OpenReview binary compiled successfully.');
}

console.log('[OpenReview] Running post-installation configuration...');
// Skill registration stays fail-safe inside installAgentSkills; native-engine
// readiness is a hard prerequisite and fails the install loudly instead.
installAgentSkills();
compileNativeService();
console.log('[OpenReview] Postinstall configuration complete.\n');
