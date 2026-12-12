import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';

const source = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8').replace(/\r\n/g, '\n');

test('web maps node-unbound cooldown directly from import_cooldown without an expiry timer', () => {
  assert.match(source, /const importCooldown = raw\.import_cooldown === true/);
  assert.match(source, /function isImportCooldownActive\(acc\) \{\s*\n\s*return acc\?\.importCooldown === true;/);
  assert.match(source, /\(importCooldown \? 'IMPORT_COOLDOWN'/);
  assert.match(source, /function effectiveAccountState\(acc\)/);
  assert.match(source, /!isImportCooldownActive\(acc\)/);
  const legacyNames = ['import_cooldown' + '_until', 'importCooldownUntil' + 'Ms', 'scheduleImportCooldown' + 'OverviewRefresh'];
  for (const legacyName of legacyNames) assert.equal(source.includes(legacyName), false);
});

test('web shows persistent node-unbound cooldown as 冷却 with an unbound-node tooltip', () => {
  assert.match(source, /statusText = '冷却';\s*\n\s*statusCls = 'tone-forced';/);
  assert.match(source, /isImportCooldownActive\(a\) \|\| isLowBalanceProtected\(a\) \|\| effectiveAccountState\(a\) !== 'HEALTHY'/);
  assert.match(source, /isImportCooldownActive\(acc\)[\s\S]*statusText = '冷却'/);
  assert.match(source, /statusText === '冷却' \? ' title="未绑定节点"' : ''/);
  assert.doesNotMatch(source, /statusText = '冷却'[\s\S]{0,80}cool_remaining/);
});