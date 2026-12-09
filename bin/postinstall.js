#!/usr/bin/env node
/** @license MIT · OpenReview Postinstall */
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);
const rootDir = join(__dirname, '..');
const distSkillsDir = existsSync(join(__dirname, 'skills')) ? join(__dirname, 'skills') : join(rootDir, 'skills');

const MANIFEST_NAME = '.openreview-managed.json';
// Explicit opt-in is the only authorization to replace locally modified files.
const forceSkillOverwrite = process.env.OPENREVIEW_FORCE_SKILL_OVERWRITE === '1';

function hashFile(path) {
  return createHash('sha256').update(readFileSync(path)).digest('hex');
}

function listBundledFiles(dir) {
  const files = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (path.includes('.git') || path.includes('node_modules') || path.includes('target')) continue;
    if (entry.isDirectory()) files.push(...listBundledFiles(path));
    else if (entry.isFile() && entry.name !== MANIFEST_NAME) files.push(path);
  }
  return files.sort();
}

// Ownership-aware copy: a destination file is replaced only when it is absent,
// already identical, or byte-identical to what a previous install wrote
// (tracked by hash in the manifest). Anything else is user-managed: preserve
// it and report the conflict instead of silently destroying local edits.
function copySkillPreserving(src, dest) {
  mkdirSync(dest, { recursive: true });
  const manifestPath = join(dest, MANIFEST_NAME);
  let previous = {};
  try {
    previous = JSON.parse(readFileSync(manifestPath, 'utf-8')).files || {};
  } catch (_) {
    // No readable manifest: every differing existing file is treated as user-managed.
  }
  const managed = {};
  const conflicts = [];
  for (const srcPath of listBundledFiles(src)) {
    const rel = relative(src, srcPath);
    const destPath = join(dest, rel);
    const srcHash = hashFile(srcPath);
    if (!existsSync(destPath) || (existsSync(destPath) && !statSync(destPath).isFile())) {
      mkdirSync(dirname(destPath), { recursive: true });
      cpSync(srcPath, destPath, { force: true });
      managed[rel] = srcHash;
      continue;
    }
    const destHash = hashFile(destPath);
    if (destHash === srcHash || forceSkillOverwrite || previous[rel] === destHash) {
      if (destHash !== srcHash) cpSync(srcPath, destPath, { force: true });
      managed[rel] = srcHash;
    } else {
      conflicts.push(destPath);
      if (previous[rel]) managed[rel] = previous[rel];
    }
  }
  writeFileSync(manifestPath, `${JSON.stringify({ files: managed }, null, 2)}\n`);
  return conflicts;
}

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
            for (const conflictPath of copySkillPreserving(src, dest)) {
              console.log(
                `  [CONFLICT] Preserved locally modified ${conflictPath}; set OPENREVIEW_FORCE_SKILL_OVERWRITE=1 to overwrite it.`,
              );
            }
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
  const cargoToml = existsSync(join(rootDir, 'Cargo.toml')) ? join(rootDir, 'Cargo.toml') : null;
  if (!cargoToml) {
    return;
  }

  try {
    const cargoCheck = spawnSync('cargo', ['--version'], { stdio: 'pipe' });
    if (cargoCheck.status !== 0) {
      return;
    }

    console.log('[OpenReview] Compiling native Rust service binary...');
    const build = spawnSync('cargo', ['build', '--release'], {
      cwd: rootDir,
      stdio: 'inherit',
      timeout: 120000,
    });
    if (build.status === 0) {
      console.log('  [PASS] Native OpenReview binary compiled successfully.');
    }
  } catch (_) {
    // Continue safely
  }
}

try {
  console.log('[OpenReview] Running post-installation configuration...');
  installAgentSkills();
  compileNativeService();
  console.log('[OpenReview] Postinstall configuration complete.\n');
} catch (_) {
  // Fail-safe: never prevent package installation from completing
}
process.exit(0);
