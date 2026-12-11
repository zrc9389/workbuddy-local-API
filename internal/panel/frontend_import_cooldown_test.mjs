import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';

const source = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8').replace(/\r\n/g, '\n');

test('web maps import cooldown with backend priority and live expiry', () => {
  assert.match(source, /const importCooldown = raw\.import_cooldown === true/);
  assert.match(source, /const importCooldownActive = importCooldown && \(importCooldownUntilMs <= 0 \|\| Date\.now\(\) < importCooldownUntilMs\)/);
  assert.match(source, /\(importCooldownActive \? 'IMPORT_COOLDOWN'/);
  assert.match(source, /function isImportCooldownActive\(acc, nowMs = Date\.now\(\)\)/);
  assert.match(source, /function effectiveAccountState\(acc\)/);
  assert.match(source, /!isImportCooldownActive\(acc\)/);
});

test('web shows import cooldown as non-routable 冷却 with force-enabled color', () => {
  assert.match(source, /statusText = '冷却';\s*\n\s*statusCls = 'tone-forced';/);
  assert.match(source, /isImportCooldownActive\(a\) \|\| isLowBalanceProtected\(a\) \|\| effectiveAccountState\(a\) !== 'HEALTHY'/);
  assert.match(source, /isImportCooldownActive\(acc\)[\s\S]*statusText = '冷却'/);
  assert.doesNotMatch(source, /statusText = '冷却'[\s\S]{0,80}cool_remaining/);
});

test('web schedules one overview refresh at earliest import cooldown expiry', () => {
  assert.match(source, /let importCooldownOverviewTimer = null/);
  assert.match(source, /function scheduleImportCooldownOverviewRefresh\(\)/);
  assert.match(source, /safeApiFetch\('\/panel\/api\/overview', \{\}, 10000\)/);
  assert.match(source, /scheduleImportCooldownOverviewRefresh\(\);/);
  assert.match(source, /Math\.max\(250, untilMs - nowMs \+ 250\)/);
});

