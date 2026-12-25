#!/usr/bin/env node
// Measure Pyodide, loaded from the npm package, on Node.
//
// new sandbox : one child process that loads Pyodide and evaluates 1 + 1,
//               timed from spawn to exit, which is what a caller pays
// agent run   : ten evaluations with fresh globals in a sandbox that exists
//
// Prints key=value lines. Every *_samples_ms value is a comma separated list
// of milliseconds, so the caller applies its own percentiles.

import { spawn } from 'node:child_process';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const self = fileURLToPath(import.meta.url);

function emit(fields) {
  for (const [key, value] of Object.entries(fields)) {
    process.stdout.write(key + '=' + value + '\n');
  }
}

function emitSamples(key, values) {
  emit({ [key]: values.map((value) => value.toFixed(4)).join(',') });
}

async function load(dir) {
  const url = pathToFileURL(path.join(dir, 'pyodide.mjs')).href;
  const module = await import(url);
  return module.loadPyodide();
}

function runChild(dir) {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [self, '--child-new', '--pyodide', dir], {
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let out = '';
    let err = '';
    child.stdout.on('data', (chunk) => {
      out += chunk;
    });
    child.stderr.on('data', (chunk) => {
      err += chunk;
    });
    child.on('error', reject);
    child.on('close', (code) => resolve({ code, out, err }));
  });
}

async function childNew(dir) {
  const pyodide = await load(dir);
  const value = await pyodide.runPythonAsync('1 + 1');
  if (Number(value) !== 2) {
    throw new Error('unexpected value ' + value);
  }
  process.stdout.write('value=2\n');
}

async function measure(dir, samples, rounds) {
  const newSandbox = [];
  for (let index = 0; index < samples; index += 1) {
    const start = process.hrtime.bigint();
    const result = await runChild(dir);
    const elapsed = Number(process.hrtime.bigint() - start) / 1e6;
    if (result.code !== 0 || result.out.indexOf('value=2') === -1) {
      const detail = (result.err || result.out).trim().slice(0, 200);
      throw new Error('the pyodide child failed: ' + detail);
    }
    newSandbox.push(elapsed);
  }

  const pyodide = await load(dir);
  await pyodide.runPythonAsync('1 + 1');

  // Prove the evaluations below really start from fresh globals.
  const first = pyodide.runPython('dict()');
  await pyodide.runPythonAsync('leaked = 1', { globals: first });
  const second = pyodide.runPython('dict()');
  let freshGlobals = false;
  try {
    await pyodide.runPythonAsync('leaked', { globals: second });
  } catch {
    freshGlobals = true;
  }
  first.destroy();
  second.destroy();

  const agentRun = [];
  for (let round = 0; round < rounds; round += 1) {
    const start = process.hrtime.bigint();
    for (let index = 0; index < 10; index += 1) {
      const globals = pyodide.runPython('dict()');
      await pyodide.runPythonAsync(index + ' + 1', { globals });
      globals.destroy();
    }
    agentRun.push(Number(process.hrtime.bigint() - start) / 1e6);
  }

  const manifest = JSON.parse(readFileSync(path.join(dir, 'package.json'), 'utf8'));
  emit({
    status: 'ok',
    tool: 'Pyodide',
    version: 'Pyodide ' + manifest.version + ' on Node ' + process.version,
  });
  emitSamples('new_sandbox_samples_ms', newSandbox);
  emitSamples('agent_run_samples_ms', agentRun);
  emit({
    globals_detail: freshGlobals ? 'a fresh dict per evaluation' : 'shared globals',
    waiting_detail:
      'one Node process, ' + (process.memoryUsage().rss / 1048576).toFixed(0) + ' MiB resident',
  });
}

const { values } = parseArgs({
  options: {
    pyodide: { type: 'string' },
    samples: { type: 'string', default: '6' },
    rounds: { type: 'string', default: '3' },
    'child-new': { type: 'boolean', default: false },
  },
});

const dir = values.pyodide;
if (!dir) {
  emit({ status: 'unavailable', reason: 'no --pyodide directory was given' });
} else if (values['child-new']) {
  try {
    await childNew(dir);
  } catch (error) {
    process.stderr.write(String(error && error.message ? error.message : error) + '\n');
    process.exit(1);
  }
} else {
  try {
    await measure(dir, Number(values.samples), Number(values.rounds));
  } catch (error) {
    emit({ status: 'unavailable', reason: String(error && error.message ? error.message : error) });
  }
}
