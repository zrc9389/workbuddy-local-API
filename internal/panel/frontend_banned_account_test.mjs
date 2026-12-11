import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';

const source = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8').replace(/\r\n/g, '\n');

test('web distinguishes explicit bans from token isolation', () => {
  assert.match(source, /const isBanned = raw\.banned === true \|\| raw\.state === 'BANNED'/);
  assert.match(source, /statusText = acc\.deletionPending \? '封号·删除挂起' : '封号'/);
  assert.match(source, /账号已封号，无法启用/);
  assert.match(source, /state: isBanned \? 'BANNED' :/);
  assert.match(source, /const isTokenBlocked = \(acc\.state === 'BLOCKED' \|\| acc\.state === 'TOKEN_EXPIRED' \|\| acc\.state === 'UNAUTHORIZED'\)/);
});
