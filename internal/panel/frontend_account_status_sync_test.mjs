import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';

const source = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8').replace(/\r\n/g, '\n');

function slice(startMarker, endMarker) {
  const start = source.indexOf(startMarker);
  assert.notEqual(start, -1, 'missing source: ' + startMarker);
  const end = source.indexOf(endMarker, start + startMarker.length);
  assert.ok(end > start, 'missing source boundary: ' + endMarker);
  return source.slice(start, end);
}

const syncOverviewFn = slice(
  '        function syncOverviewData(ov) {',
  '        function clearAccountNodeOrderCache() {',
);

const effectiveAccountStateFn = slice(
  '        function effectiveAccountState(acc) {',
  '        function isAccountRoutable(acc) {',
);

function createHarness() {
  const state = {accounts: [], configThreshold: 100};
  const ctx = vm.createContext({
    Array, Boolean, Date, Math, Number, Object, String,
    WBState: state,
    rememberAccountRevision: (_uid, rev) => Number(rev || 0),
    resolveAccountDisplayName: (nick, uid, fb) => nick || uid || fb,
    formatCooldownStamp: () => '—',
    effectiveAccountCooldownMs: () => 0,
    scheduleImportCooldownOverviewRefresh: () => {},
    isImportCooldownActive: (acc) => Boolean(acc && acc._importActive),
    activeModelCooldowns: (acc) => (acc && Array.isArray(acc.modelCooldowns) ? acc.modelCooldowns : []),
  });
  vm.runInContext(syncOverviewFn + '\n' + effectiveAccountStateFn, ctx);
  return {
    state,
    syncOverviewData: ctx.syncOverviewData,
    effectiveAccountState: ctx.effectiveAccountState,
  };
}

test('syncOverviewData aligns DISABLED > PAUSED precedence with pool.PrimaryStatus', () => {
  const {state, syncOverviewData} = createHarness();
  syncOverviewData({
    accounts: [
      {uid: 'u1', paused: true, disabled: true, manual_disabled: true},
      {uid: 'u2', paused: true, disabled: false, manual_disabled: false},
    ],
  });
  assert.equal(state.accounts[0].state, 'DISABLED');
  assert.equal(state.accounts[1].state, 'PAUSED');
});

test('syncOverviewData clears egressMissing when backend reports egress_missing: false', () => {
  const {state, syncOverviewData} = createHarness();
  syncOverviewData({
    accounts: [{uid: 'u1', egress: 'node-a', egress_missing: true}],
  });
  assert.equal(state.accounts[0].egressMissing, true);

  syncOverviewData({
    accounts: [{uid: 'u1', egress: 'node-a', egress_missing: false}],
  });
  assert.equal(state.accounts[0].egressMissing, false);
});

test('effectiveAccountState preserves DISABLED > PAUSED and keeps single-model cooldown HEALTHY', () => {
  const {effectiveAccountState} = createHarness();
  assert.equal(
    effectiveAccountState({state: 'IMPORT_COOLDOWN', _importActive: false, paused: true, disabled: true}),
    'DISABLED',
  );
  assert.equal(
    effectiveAccountState({
      state: 'IMPORT_COOLDOWN',
      _importActive: false,
      cooling: false,
      modelCooldowns: [{model: 'claude-sonnet'}],
    }),
    'HEALTHY',
  );
});
