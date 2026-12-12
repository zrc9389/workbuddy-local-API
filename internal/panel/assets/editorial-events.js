/**
 * editorial-events.js
 * WorkBuddy Panel 生产级 CSP 事件委托系统 (符合 script-src-attr 'none')
 * 零内联 on* 属性，基于语义化 data-action 与 data-hover-* 实现安全分发
 */

export function handleDataAction(el, ev) {
    const action = el.dataset?.action;
    if (!action) return false;
    const globalObj = typeof window !== 'undefined' ? window : globalThis;
    const wb = globalObj.WBState;
    const hintStageTransition = (mode) => {
        if (typeof globalObj.requestStageTransition === 'function') globalObj.requestStageTransition(mode);
    };

    switch (action) {
        case 'generate-mobile-code':
            if (typeof globalObj.generateMobilePairingCode === 'function') globalObj.generateMobilePairingCode();
            return true;
        case 'refresh-mobile-pairing':
            if (typeof globalObj.refreshMobilePairingStatus === 'function') globalObj.refreshMobilePairingStatus();
            return true;
        case 'revoke-mobile-device':
            if (typeof globalObj.revokeMobileDevice === 'function') globalObj.revokeMobileDevice(el.dataset.deviceId);
            return true;
        case 'edit-mobile-endpoint':
            if (typeof globalObj.beginMobileEndpointEdit === 'function') globalObj.beginMobileEndpointEdit();
            return true;
        case 'save-mobile-endpoint':
            if (typeof globalObj.saveMobileEndpoint === 'function') {
                const input = document.getElementById('mobile-public-endpoint');
                globalObj.saveMobileEndpoint(input ? input.value : '');
            }
            return true;
        case 'restore-mobile-endpoint':
            if (typeof globalObj.restoreMobileEndpoint === 'function') globalObj.restoreMobileEndpoint();
            return true;
        case 'cancel-mobile-endpoint':
            if (typeof globalObj.cancelMobileEndpointEdit === 'function') globalObj.cancelMobileEndpointEdit();
            return true;
        case 'begin-mobile-tls-rotate':
            if (typeof globalObj.beginMobileTlsRotate === 'function') globalObj.beginMobileTlsRotate();
            return true;
        case 'confirm-mobile-tls-rotate':
            if (typeof globalObj.confirmMobileTlsRotate === 'function') globalObj.confirmMobileTlsRotate();
            return true;
        case 'cancel-mobile-tls-rotate':
            if (typeof globalObj.cancelMobileTlsRotate === 'function') globalObj.cancelMobileTlsRotate();
            return true;
        case 'switch-system-settings-tab':
            hintStageTransition('tab-swap');
            if (typeof globalObj.switchSystemSettingsTab === 'function') globalObj.switchSystemSettingsTab(el.dataset.tab);
            return true;
        case 'switch-customization-tab':
            hintStageTransition('tab-swap');
            if (typeof globalObj.switchCustomizationTab === 'function') globalObj.switchCustomizationTab(el.dataset.tab);
            return true;
        case 'select-custom-music':
            if (typeof globalObj.selectCustomMusic === 'function') globalObj.selectCustomMusic(el.dataset.musicId);
            return true;
        case 'delete-custom-music':
            if (typeof globalObj.deleteCustomMusic === 'function') globalObj.deleteCustomMusic(el.dataset.musicId);
            return true;
        case 'select-custom-slogan':
            if (typeof globalObj.selectCustomSlogan === 'function') globalObj.selectCustomSlogan(el.dataset.sloganId);
            return true;
        case 'delete-custom-slogan':
            if (typeof globalObj.deleteCustomSlogan === 'function') globalObj.deleteCustomSlogan(el.dataset.sloganId);
            return true;
        case 'select-custom-theme':
            if (typeof globalObj.selectCustomTheme === 'function') globalObj.selectCustomTheme(el.dataset.themeId);
            return true;
        case 'switch-login-realm':
            if (typeof globalObj.switchLoginRealm === 'function') globalObj.switchLoginRealm(el.dataset.realm);
            return true;
        case 'open-oauth':
            if (typeof globalObj.openOAuthLoginLink === 'function') globalObj.openOAuthLoginLink();
            return true;
        case 'reset-oauth':
            if (typeof globalObj.resetOAuthLoginLink === 'function') globalObj.resetOAuthLoginLink();
            return true;
        case 'copy-oauth':
            if (typeof globalObj.copyOAuthLoginLink === 'function') globalObj.copyOAuthLoginLink();
            return true;
        case 'open-default-egress-stage':
            hintStageTransition('drill-in');
            if (wb) {
                wb.selectingSystemDefault = true;
                wb.accountNodePage = 0;
                wb.frozenAccountNodeIds = null;
            }
            if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(true);
            return true;
        case 'toggle-default-egress-picker':
            hintStageTransition('tab-swap');
            if (wb) wb.pickingDefaultEgress = !wb.pickingDefaultEgress;
            if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(false);
            return true;
        case 'select-default-egress':
            if (typeof globalObj.selectSystemDefaultEgress === 'function') globalObj.selectSystemDefaultEgress(el.dataset.node);
            return true;
        case 'refresh-single-account':
            if (typeof globalObj.refreshSingleAccount === 'function') globalObj.refreshSingleAccount(el.dataset.uid, el);
            return true;
        case 'bind-egress':
            if (typeof globalObj.bindAccountEgress === 'function') globalObj.bindAccountEgress(el.dataset.uid, el.dataset.node);
            return true;
        case 'bind-egress-timeout':
            if (typeof globalObj.handleTimedOutEgressClick === 'function') globalObj.handleTimedOutEgressClick(el.dataset.uid, el.dataset.node);
            return true;
        case 'probe-account-nodes':
            if (typeof globalObj.probeAccountPickerNodes === 'function') globalObj.probeAccountPickerNodes();
            return true;
        case 'refresh-account-subs':
            if (typeof globalObj.refreshAccountPickerSubs === 'function') globalObj.refreshAccountPickerSubs();
            return true;
        case 'toggle-account-manual':
            if (typeof globalObj.toggleAccountManual === 'function') globalObj.toggleAccountManual(el.dataset.uid, el);
            return true;
        case 'delete-account':
            if (typeof globalObj.deleteAccountItem === 'function') globalObj.deleteAccountItem(el.dataset.uid);
            return true;
        case 'clear-selected-account':
            hintStageTransition('drill-out');
            if (wb) { wb.selectedAccountUid = null; wb.frozenAccountNodeIds = null; wb.frozenAccountNodesUid = null; }
            if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(true);
            return true;
        case 'view-account-cooldowns':
            hintStageTransition('drill-in');
            if (wb) {
                wb.cooldownInspectUid = el.dataset.uid || '';
                wb.cooldownInspectPage = 0;
                wb.selectedAccountUid = null;
            }
            if (typeof globalObj.notifyEditorialStatus === 'function') globalObj.notifyEditorialStatus('COOLDOWN INSPECT // ACC: ' + (el.dataset.uid || '').toUpperCase());
            if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(true);
            return true;
        case 'close-account-cooldowns':
            hintStageTransition('drill-out');
            if (wb) wb.cooldownInspectUid = null;
            if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(true);
            return true;
        case 'select-account-egress':
            hintStageTransition('drill-in');
            if (wb) {
                wb.selectedAccountUid = el.dataset.uid;
                wb.accountNodePage = 0;
            }
            if (typeof globalObj.notifyEditorialStatus === 'function') globalObj.notifyEditorialStatus('SELECT EGRESS // ACC: ' + (el.dataset.name || '').toUpperCase());
            if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(true);
            return true;
        case 'set-account-filter':
            hintStageTransition('tab-swap');
            if (wb) {
                wb.accountFilter = el.dataset.filter;
                wb.accountPage = 0;
                try { if (typeof localStorage !== 'undefined') localStorage.setItem('wb_account_filter', el.dataset.filter); } catch (_) {}
            }
            if (typeof globalObj.notifyEditorialStatus === 'function') globalObj.notifyEditorialStatus('ACCOUNT FILTER -> ' + el.dataset.filter);
            if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(true);
            return true;
        case 'set-egress-tab':
            hintStageTransition('tab-swap');
            if (wb) {
                wb.egressTab = el.dataset.tab;
                wb.egressPage = 0;
                try { if (typeof localStorage !== 'undefined') localStorage.setItem('wb_egress_tab', el.dataset.tab); } catch (_) {}
            }
            if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(true);
            return true;
        case 'probe-node':
            if (typeof globalObj.probeSingleNode === 'function') globalObj.probeSingleNode(el.dataset.nodeId);
            return true;
        case 'toggle-sub':
            if (typeof globalObj.toggleDisableSub === 'function') globalObj.toggleDisableSub(el.dataset.subId);
            return true;
        case 'select-sub':
            if (typeof globalObj.selectActiveSub === 'function') globalObj.selectActiveSub(el.dataset.subId);
            return true;
        case 'delete-sub':
            if (typeof globalObj.deleteSubscription === 'function') globalObj.deleteSubscription(el.dataset.subId);
            return true;
        case 'refresh-sub':
            if (typeof globalObj.refreshSingleSub === 'function') globalObj.refreshSingleSub(el.dataset.subId);
            return true;
        case 'toggle-maintenance-pause':
            if (typeof globalObj.togglePauseAllTasks === 'function') globalObj.togglePauseAllTasks();
            return true;
        case 'set-task-step':
            hintStageTransition(el.dataset.stepCode ? 'drill-in' : 'drill-out');
            if (wb && wb.tasks) wb.tasks.selectedStepCode = el.dataset.stepCode || null;
            if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(true);
            return true;
        case 'run-task-step':
            if (typeof globalObj.startMaintenance === 'function') {
                const step = String(el.dataset.stepKey || '').trim().toLowerCase();
                if (step && step !== 'token') void globalObj.startMaintenance([step]);
            }
            return true;
        case 'set-usage-range':
            hintStageTransition('tab-swap');
            if (typeof globalObj.setUsageRange === 'function') {
                globalObj.setUsageRange(el.dataset.range);
            } else if (wb) {
                wb.usageRange = el.dataset.range;
                if (typeof globalObj.syncDynamicBottomButtons === 'function') globalObj.syncDynamicBottomButtons();
                if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(true);
            }
            return true;
        case 'open-usage-model':
            if (typeof globalObj.openUsageModel === 'function') globalObj.openUsageModel(el.dataset.model);
            return true;
        case 'close-usage-model':
            hintStageTransition('drill-out');
            if (typeof globalObj.closeUsageModel === 'function') globalObj.closeUsageModel();
            return true;
        case 'set-package-view':
            hintStageTransition(wb?.selectedPackageUid ? 'drill-out' : 'tab-swap');
            if (wb) {
                wb.packageView = el.dataset.view;
                if (el.dataset.expiring !== undefined) {
                    wb.packageExpiringOnly = el.dataset.expiring === 'true';
                    wb.packageAccountPage = 0;
                }
            }
            if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(true);
            return true;
        case 'select-package-uid':
            hintStageTransition('drill-in');
            if (wb) {
                wb.selectedPackageUid = el.dataset.uid || null;
                wb.packageDetailPage = 0;
            }
            if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(true);
            return true;
        case 'set-log-filter':
            hintStageTransition('tab-swap');
            if (wb) {
                wb.logFilterCode = el.dataset.filter;
                wb.logPage = 0;
            }
            if (typeof globalObj.notifyEditorialStatus === 'function') globalObj.notifyEditorialStatus('LOG FILTER -> ' + el.dataset.filter);
            if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(true);
            return true;
        case 'select-log':
            hintStageTransition('drill-in');
            if (typeof globalObj.selectLogDetail === 'function') {
                globalObj.selectLogDetail(el.dataset.id);
                return true;
            }
            if (wb) wb.selectedLogId = el.dataset.id;
            if (typeof globalObj.notifyEditorialStatus === 'function') globalObj.notifyEditorialStatus('INSPECTING TRACE // ' + el.dataset.id);
            if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(true);
            return true;
        case 'clear-selected-log':
            hintStageTransition('drill-out');
            if (wb) wb.selectedLogId = null;
            if (typeof globalObj.renderEditorialStage === 'function') globalObj.renderEditorialStage(true);
            return true;
        case 'toggle-log-series':
            if (typeof globalObj.toggleLogModelSeries === 'function') globalObj.toggleLogModelSeries(el.dataset.series);
            return true;
        case 'clear-log-series-highlight':
            if (typeof globalObj.clearLogModelSeriesHighlight === 'function') globalObj.clearLogModelSeriesHighlight();
            return true;
        case 'trigger-music-input':
            const doc = el?.ownerDocument || (typeof document !== 'undefined' ? document : globalObj.document);
            const input = doc?.getElementById('custom-music-file-hidden');
            if (typeof globalObj.openCustomMusicPicker === 'function') globalObj.openCustomMusicPicker(el, input);
            else input?.click();
            return true;
        case 'trigger-import-json':
            if (typeof globalObj.triggerImportJsonConfig === 'function') globalObj.triggerImportJsonConfig();
            return true;
        case 'export-json':
            if (typeof globalObj.exportGlobalJsonConfig === 'function') globalObj.exportGlobalJsonConfig();
            return true;
        case 'hover-package':
            if (typeof globalObj.hoverPackageModelPoint === 'function') globalObj.hoverPackageModelPoint(parseInt(el.dataset.idx, 10));
            return true;
        case 'page-change':
            const fnName = el.dataset.pageFn;
            const pageVal = parseInt(el.dataset.page, 10);
            if (typeof globalObj[fnName] === 'function') {
                globalObj[fnName](pageVal);
            }
            return true;
    }
    return false;
}

export function initEditorialEventDelegation(targetDoc) {
    const globalObj = typeof window !== 'undefined' ? window : globalThis;
    const doc = targetDoc || (typeof document !== 'undefined' ? document : globalObj.document);
    if (!doc || doc._editorialDelegated) return;
    doc._editorialDelegated = true;

    // 1. 全局点击委托 (click)
    doc.addEventListener('click', (ev) => {
        const el = ev.target?.closest ? ev.target.closest('[data-action]') : null;
        if (!el) return;
        if (handleDataAction(el, ev)) {
            ev.preventDefault();
        }
    }, true);

    // 2. 文件变更委托 (change)
    doc.addEventListener('change', (ev) => {
        const el = ev.target?.closest ? (ev.target.closest('[data-action-change="custom-music-file"]') || (ev.target?.id === 'custom-music-file-hidden' ? ev.target : null)) : null;
        if (el && typeof globalObj.handleCustomMusicFileSelected === 'function') {
            globalObj.handleCustomMusicFileSelected(el);
        }
    }, true);

    // 3. 键盘回车委托 (keydown Enter)
    doc.addEventListener('keydown', (ev) => {
        if (ev.key === 'Enter') {
            const el = ev.target?.closest ? ev.target.closest('[data-action-enter="import-callback-url"]') : null;
            if (el && typeof globalObj.importFromPastedCallbackUrl === 'function') {
                ev.preventDefault();
                globalObj.importFromPastedCallbackUrl();
            }
        }
    }, true);

    // 4. 鼠标悬停高亮委托 (mouseover 冒泡)
    doc.addEventListener('mouseover', (ev) => {
        const el = ev.target?.closest ? ev.target.closest('[data-hover-vertex]') : null;
        if (el && typeof globalObj.setVertexHover === 'function') {
            globalObj.setVertexHover(parseInt(el.dataset.hoverVertex, 10), el.dataset.hoverLabel || '');
        }
        const modelEl = ev.target?.closest ? ev.target.closest('[data-hover-model]') : null;
        if (modelEl) {
            const type = modelEl.dataset.hoverModel.toLowerCase().replace(/model$/, '');
            const idx = parseInt(modelEl.dataset.hoverIdx, 10);
            if (type === 'usage' && typeof globalObj.hoverUsagePoint === 'function') globalObj.hoverUsagePoint(idx);
            else if (type === 'error' && typeof globalObj.hoverErrorModelPoint === 'function') globalObj.hoverErrorModelPoint(idx);
            else if (type === 'package' && typeof globalObj.hoverPackageModelPoint === 'function') globalObj.hoverPackageModelPoint(idx);
            else if (type === 'account' && typeof globalObj.hoverAccountModelPoint === 'function') globalObj.hoverAccountModelPoint(idx);
        }
    }, true);

    // 5. 鼠标离开恢复委托 (mouseout 冒泡)
    doc.addEventListener('mouseout', (ev) => {
        const el = ev.target?.closest ? ev.target.closest('[data-hover-vertex]') : null;
        if (el && (!ev.relatedTarget || !el.contains(ev.relatedTarget)) && typeof globalObj.setVertexHover === 'function') {
            globalObj.setVertexHover(-1);
        }
        const modelEl = ev.target?.closest ? ev.target.closest('[data-hover-model]') : null;
        if (modelEl && (!ev.relatedTarget || !modelEl.contains(ev.relatedTarget))) {
            const type = modelEl.dataset.hoverModel.toLowerCase().replace(/model$/, '');
            if (type === 'usage' && typeof globalObj.hoverUsagePoint === 'function') globalObj.hoverUsagePoint(-1);
            else if (type === 'error' && typeof globalObj.hoverErrorModelPoint === 'function') globalObj.hoverErrorModelPoint(-1);
            else if (type === 'package' && typeof globalObj.hoverPackageModelPoint === 'function') globalObj.hoverPackageModelPoint(-1);
            else if (type === 'account' && typeof globalObj.hoverAccountModelPoint === 'function') globalObj.hoverAccountModelPoint(-1);
        }
    }, true);

    // 6. 输入框聚焦高亮委托 (focusin)
    doc.addEventListener('focusin', (ev) => {
        const el = ev.target?.closest ? ev.target.closest('[data-hover-vertex]') : null;
        if (el && typeof globalObj.setVertexHover === 'function') {
            globalObj.setVertexHover(parseInt(el.dataset.hoverVertex, 10), el.dataset.hoverLabel || '');
        }
    }, true);

    // 7. 输入框失焦恢复委托 (focusout)
    doc.addEventListener('focusout', (ev) => {
        const el = ev.target?.closest ? ev.target.closest('[data-hover-vertex]') : null;
        if (el && typeof globalObj.setVertexHover === 'function') {
            globalObj.setVertexHover(-1);
        }
    }, true);

    // 8. 触屏图表点击/滑动已统一收敛至 geometric.js，避免与 pointerdown 重复触发 hover*Point。
}
