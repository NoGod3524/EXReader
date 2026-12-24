// SPDX-License-Identifier: MIT
package org.exreader.host;

import android.app.Activity;
import android.app.AlertDialog;
import android.text.InputType;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import org.exreader.credentials.CredentialStore;

import java.text.SimpleDateFormat;
import java.util.Arrays;
import java.util.Date;
import java.util.Locale;

/**
 * Production EXReader 2.0 cross-device reading sync dialog backed by the shared
 * C++20 {@code portable-sync2} core (Windows Desktop 2.0 schema v2 compatible).
 */
final class V2SyncDialog {
    interface Host {
        ExReader2Core core();
        boolean saveHistoryEnabled();
        V2SyncCredentials credentials();
        void runSyncWork(String label, Runnable task);
        void cancelActiveSync();
        void exportOfflineSnapshot();
        void importOfflineSnapshot();
        void openLegacyCloudSync();
        boolean hasLegacyCloudSync();
    }

    private static final int INK = 0xFF2B2722;
    private static final int MUTED = 0xFF746C61;
    private static final int CARD = 0xFFFFFFFF;
    private static final int BORDER = 0xFFE0D8CA;
    private static final int ACCENT_TEAL = 0xFF1E6B73;
    private static final int WARN = 0xFF9C4B26;

    private final Activity activity;
    private final Host host;
    private AlertDialog dialog;
    private TextView statusView, detailView, conflictsView;
    private CheckBox consentBox;
    private Button syncNowButton, cancelButton, webdavConfigButton, exportSnapshotButton,
            importSnapshotButton, folderSyncButton, disconnectButton, legacyButton;
    private boolean busy;
    private ExReader2Core.SyncStatus latestStatus;
    private volatile V2DavTransport activeTransport;

    V2SyncDialog(Activity activity, Host host) {
        this.activity = activity;
        this.host = host;
    }

    boolean isShowing() {
        return dialog != null && dialog.isShowing();
    }

    void dismiss() {
        if (dialog != null) {
            dialog.dismiss();
            dialog = null;
        }
    }

    void show(ExReader2Core.SyncStatus initial, boolean isBusy) {
        this.latestStatus = initial;
        this.busy = isBusy;
        if (dialog != null && dialog.isShowing()) {
            render(initial, isBusy);
            return;
        }
        int pad = V2Ui.dp(activity, 16f);
        ScrollView scroll = new ScrollView(activity);
        LinearLayout panel = new LinearLayout(activity);
        panel.setOrientation(LinearLayout.VERTICAL);
        panel.setPadding(pad, V2Ui.dp(activity, 8f), pad, V2Ui.dp(activity, 8f));
        scroll.addView(panel);

        statusView = new TextView(activity);
        statusView.setContentDescription("同步状态");
        statusView.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        statusView.setTextSize(14f);
        statusView.setTextColor(INK);
        panel.addView(statusView);

        detailView = new TextView(activity);
        detailView.setContentDescription("跨设备同步详情");
        detailView.setTextSize(12f);
        detailView.setTextColor(MUTED);
        detailView.setPadding(0, V2Ui.dp(activity, 4f), 0, V2Ui.dp(activity, 8f));
        panel.addView(detailView);

        TextView privacyBox = new TextView(activity);
        privacyBox.setText("默认完全离线，仅在主动启用并点击同步后传输：\n"
                + "· 兼容 Windows 2.0 设备快照（schema v2）\n"
                + "· 仅同步阅读位置、书签、元数据、高亮/笔记及删除墓碑\n"
                + "· 绝不上传书籍原文件、本地路径、文件名或密码\n"
                + "· 受限复制批注自动脱敏（单向粘性）");
        privacyBox.setTextSize(11.5f);
        privacyBox.setTextColor(MUTED);
        privacyBox.setPadding(V2Ui.dp(activity, 10f), V2Ui.dp(activity, 8f),
                V2Ui.dp(activity, 10f), V2Ui.dp(activity, 8f));
        V2Ui.rounded(privacyBox, 0xFFF7F2E7, BORDER, 1, 10f);
        panel.addView(privacyBox);

        consentBox = new CheckBox(activity);
        consentBox.setText("我已了解并同意启用跨设备阅读记录同步");
        consentBox.setTextSize(12.5f);
        consentBox.setTextColor(INK);
        consentBox.setContentDescription("同意启用跨设备同步");
        consentBox.setChecked(initial != null && initial.enabled);
        LinearLayout.LayoutParams consentParams = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        consentParams.setMargins(0, V2Ui.dp(activity, 8f), 0, V2Ui.dp(activity, 6f));
        panel.addView(consentBox, consentParams);

        webdavConfigButton = actionButton(panel, "配置 HTTPS WebDAV", "配置跨设备同步账号",
                false, this::showWebDavConfig);

        LinearLayout row = new LinearLayout(activity);
        row.setOrientation(LinearLayout.HORIZONTAL);
        LinearLayout.LayoutParams rowParams = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        rowParams.setMargins(0, V2Ui.dp(activity, 4f), 0, V2Ui.dp(activity, 4f));
        panel.addView(row, rowParams);

        syncNowButton = inlineButton(row, "立即同步", "立即执行跨设备同步", true, () -> {
            if (!requireConsent()) return;
            ExReader2Core.SyncStatus st = latestStatus;
            if (st == null || st.backend == ExReader2Core.SYNC_BACKEND_NONE) {
                showWebDavConfig();
                return;
            }
            if (st.backend == ExReader2Core.SYNC_BACKEND_FOLDER) {
                if (st.folderPath.isEmpty()) {
                    showFolderDialog();
                } else {
                    host.runSyncWork("folder", () -> runFolderSync(st.folderPath));
                }
            } else {
                if (st.webdavUrl.isEmpty()) showWebDavConfig();
                else host.runSyncWork("webdav", () -> runWebDavSync(st.webdavUrl, st.username, st.accountId));
            }
        }, true);
        cancelButton = inlineButton(row, "取消同步", "取消当前同步", false, () -> {
            V2DavTransport active = activeTransport;
            if (active != null) active.cancel();
            host.cancelActiveSync();
        }, false);

        TextView offlineHeader = new TextView(activity);
        offlineHeader.setText("离线传输（无需服务器）");
        offlineHeader.setTextSize(12f);
        offlineHeader.setTextColor(MUTED);
        offlineHeader.setPadding(0, V2Ui.dp(activity, 10f), 0, V2Ui.dp(activity, 4f));
        panel.addView(offlineHeader);

        LinearLayout offlineRow = new LinearLayout(activity);
        offlineRow.setOrientation(LinearLayout.HORIZONTAL);
        panel.addView(offlineRow);
        exportSnapshotButton = inlineButton(offlineRow, "导出快照", "导出 Windows 兼容设备快照",
                false, host::exportOfflineSnapshot, true);
        importSnapshotButton = inlineButton(offlineRow, "导入快照", "导入 Windows 兼容设备快照",
                false, host::importOfflineSnapshot, false);

        folderSyncButton = actionButton(panel, "通过本地文件夹同步", "选择本地文件夹执行同步",
                false, this::showFolderDialog);

        disconnectButton = actionButton(panel, "断开并清除同步凭据", "断开同步并清除凭据",
                false, this::confirmDisconnect);

        conflictsView = new TextView(activity);
        conflictsView.setContentDescription("同步冲突列表");
        conflictsView.setTextSize(12f);
        conflictsView.setTextColor(WARN);
        conflictsView.setPadding(V2Ui.dp(activity, 10f), V2Ui.dp(activity, 8f),
                V2Ui.dp(activity, 10f), V2Ui.dp(activity, 8f));
        V2Ui.rounded(conflictsView, 0xFFFFF4EE, 0xFFE8C6B5, 1, 10f);
        LinearLayout.LayoutParams conflictParams = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        conflictParams.setMargins(0, V2Ui.dp(activity, 8f), 0, 4);
        panel.addView(conflictsView, conflictParams);

        if (host.hasLegacyCloudSync()) {
            TextView legacyNote = new TextView(activity);
            legacyNote.setText("其他选项（与设备快照同步相互独立）");
            legacyNote.setTextSize(11f);
            legacyNote.setTextColor(MUTED);
            legacyNote.setPadding(0, V2Ui.dp(activity, 10f), 0, V2Ui.dp(activity, 4f));
            panel.addView(legacyNote);
            legacyButton = actionButton(panel, "旧版云盘书库（可选）", "打开旧版云盘书库与原件共享",
                    false, () -> {
                        dismiss();
                        host.openLegacyCloudSync();
                    });
        }

        dialog = new AlertDialog.Builder(activity)
                .setTitle("跨设备同步")
                .setView(scroll)
                .setNegativeButton("关闭", null)
                .create();
        dialog.setOnDismissListener(d -> {
            dialog = null;
            statusView = null;
            detailView = null;
            conflictsView = null;
        });
        dialog.show();
        render(initial, isBusy);
    }

    void render(ExReader2Core.SyncStatus st, boolean isBusy) {
        this.latestStatus = st;
        this.busy = isBusy;
        if (statusView == null) return;
        String headline;
        if (isBusy) {
            headline = "正在同步，请稍候…（可随时取消）";
        } else if (st == null || !st.enabled || st.backend == ExReader2Core.SYNC_BACKEND_NONE) {
            headline = "已断开（默认离线）";
        } else if (st.backend == ExReader2Core.SYNC_BACKEND_WEBDAV) {
            headline = "已配置 HTTPS WebDAV · " + (st.webdavUrl.isEmpty() ? "未填写地址" : st.webdavUrl);
        } else {
            headline = "已配置文件夹同步";
        }
        if (st != null && !st.lastError.isEmpty() && !isBusy) {
            headline += "\n提示：" + st.lastError;
        }
        statusView.setText(headline);

        StringBuilder info = new StringBuilder();
        if (st != null) {
            if (!st.deviceId.isEmpty()) {
                info.append("本机设备 ID：").append(st.deviceId.substring(0, Math.min(8, st.deviceId.length())));
            }
            info.append(" · 序号 ").append(st.seq);
            if (!st.username.isEmpty() && st.backend == ExReader2Core.SYNC_BACKEND_WEBDAV) {
                info.append("\n账号：").append(st.username)
                        .append(st.hasStoredCredential ? "（凭据已存 Keystore）" : "（未持久化凭据）");
            }
            if (st.lastSyncAt > 0) {
                String time = new SimpleDateFormat("yyyy-MM-dd HH:mm", Locale.getDefault())
                        .format(new Date(st.lastSyncAt));
                info.append("\n上次同步：").append(time);
            }
            if (!st.lastSummary.isEmpty()) {
                info.append("\n").append(st.lastSummary);
            }
            if (st.redactedCount > 0) {
                info.append("\n已脱敏受限摘录：").append(st.redactedCount).append(" 条");
            }
        }
        if (!host.saveHistoryEnabled()) {
            if (info.length() > 0) info.append('\n');
            info.append("已关闭“保存阅读历史”：本次不会同步阅读位置与书签");
        }
        detailView.setText(info.toString());

        if (st != null && !st.conflicts.isEmpty()) {
            StringBuilder cb = new StringBuilder("保留的冲突记录（共 ")
                    .append(st.conflicts.size()).append(" 条，未静默丢弃）：");
            int limit = Math.min(st.conflicts.size(), 5);
            for (int i = 0; i < limit; i++) {
                ExReader2Core.SyncConflict c = st.conflicts.get(i);
                String loserDev = c.loserDeviceId.length() > 8
                        ? c.loserDeviceId.substring(0, 8) : c.loserDeviceId;
                cb.append("\n· 另一版本（").append(loserDev).append("）：")
                        .append(c.loserText.isEmpty() ? "（无文本）" : c.loserText);
            }
            if (st.conflicts.size() > limit) {
                cb.append("\n… 以及另外 ").append(st.conflicts.size() - limit).append(" 条冲突");
            }
            conflictsView.setText(cb.toString());
            conflictsView.setVisibility(View.VISIBLE);
        } else {
            conflictsView.setVisibility(View.GONE);
        }

        if (syncNowButton != null) syncNowButton.setEnabled(!isBusy);
        if (cancelButton != null) cancelButton.setEnabled(isBusy);
        if (webdavConfigButton != null) webdavConfigButton.setEnabled(!isBusy);
        if (exportSnapshotButton != null) exportSnapshotButton.setEnabled(!isBusy);
        if (importSnapshotButton != null) importSnapshotButton.setEnabled(!isBusy);
        if (folderSyncButton != null) folderSyncButton.setEnabled(!isBusy);
        if (disconnectButton != null) {
            disconnectButton.setEnabled(!isBusy && st != null
                    && (st.enabled || st.backend != ExReader2Core.SYNC_BACKEND_NONE
                    || st.hasStoredCredential || st.baselineBookCount > 0));
        }
        if (legacyButton != null) legacyButton.setEnabled(!isBusy);
        if (consentBox != null && st != null && st.enabled && !consentBox.isChecked()) {
            consentBox.setChecked(true);
        }
    }

    private boolean requireConsent() {
        if (consentBox != null && consentBox.isChecked()) return true;
        new AlertDialog.Builder(activity)
                .setTitle("需要明确同意")
                .setMessage("请先勾选“我已了解并同意启用跨设备阅读记录同步”。EXReader 默认完全离线，不会在未授权时同步。")
                .setPositiveButton("知道了", null)
                .show();
        return false;
    }

    private void showWebDavConfig() {
        if (!requireConsent()) return;
        LinearLayout form = new LinearLayout(activity);
        form.setOrientation(LinearLayout.VERTICAL);
        int pad = V2Ui.dp(activity, 18f);
        form.setPadding(pad, V2Ui.dp(activity, 8f), pad, 0);

        EditText urlInput = field(form, "HTTPS WebDAV 目录地址（必须以 / 结尾）",
                "WebDAV 地址", InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        if (latestStatus != null && !latestStatus.webdavUrl.isEmpty()) {
            urlInput.setText(latestStatus.webdavUrl);
        }
        EditText userInput = field(form, "用户名", "WebDAV 用户名", InputType.TYPE_CLASS_TEXT);
        if (latestStatus != null && !latestStatus.username.isEmpty()) {
            userInput.setText(latestStatus.username);
        }
        EditText passInput = field(form, "密码或应用专用密码", "WebDAV 密码",
                InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);

        TextView note = new TextView(activity);
        note.setText("强制 HTTPS，拒绝重定向；凭据与地址和用户名绑定，不会写入 sync.json 或日志。");
        note.setTextSize(11f);
        note.setTextColor(MUTED);
        note.setPadding(0, V2Ui.dp(activity, 8f), 0, 0);
        form.addView(note);

        java.util.function.Consumer<Boolean> save = persistKeystore -> {
            String rawUrl = urlInput.getText().toString().trim();
            String username = userInput.getText().toString().trim();
            char[] password = new char[passInput.length()];
            passInput.getText().getChars(0, password.length, password, 0);
            passInput.setText("");
            final String normalized;
            try {
                normalized = ExReader2Core.syncValidateUrl(rawUrl, false);
            } catch (IllegalArgumentException error) {
                Arrays.fill(password, '\0');
                new AlertDialog.Builder(activity)
                        .setTitle("地址无效")
                        .setMessage(error.getMessage())
                        .setPositiveButton("知道了", null)
                        .show();
                return;
            }
            if (password.length == 0 && (latestStatus == null
                    || !normalized.equals(latestStatus.webdavUrl)
                    || !username.equals(latestStatus.username)
                    || !latestStatus.hasStoredCredential)) {
                Arrays.fill(password, '\0');
                new AlertDialog.Builder(activity)
                        .setTitle("需要凭据")
                        .setMessage("更换地址或用户名时必须重新输入密码或应用专用密码。")
                        .setPositiveButton("知道了", null)
                        .show();
                return;
            }
            host.runSyncWork("configure", () -> {
                byte[] auth = null;
                try {
                    ExReader2Core core = host.core();
                    if (core == null) return;
                    ExReader2Core.SyncStatus before = core.syncStatus();
                    boolean endpointChanged = !normalized.equals(before.webdavUrl)
                            || !username.equals(before.username);
                    if (endpointChanged) {
                        host.credentials().forget(before.accountId);
                    }
                    ExReader2Core.SyncStatus updated = core.syncConfigure(
                            true, ExReader2Core.SYNC_BACKEND_WEBDAV, "",
                            normalized, username,
                            persistKeystore && (password.length > 0 || (!endpointChanged && before.hasStoredCredential)),
                            false);
                    if (password.length > 0) {
                        auth = V2SyncCredentials.buildBasicAuth(username, password);
                        int code = host.credentials().save(
                                updated.accountId, normalized, username, auth, persistKeystore);
                        if (code != CredentialStore.OK) {
                            throw new IllegalStateException(
                                    code == CredentialStore.UNAVAILABLE
                                            ? "安全凭据存储暂不可用，可选择“仅本次使用”"
                                            : "安全凭据保存失败");
                        }
                    }
                } finally {
                    Arrays.fill(password, '\0');
                    if (auth != null) Arrays.fill(auth, (byte) 0);
                }
            });
        };

        new AlertDialog.Builder(activity)
                .setTitle("HTTPS WebDAV 配置")
                .setView(form)
                .setPositiveButton("安全保存（Keystore）", (d, w) -> save.accept(true))
                .setNeutralButton("仅本次使用", (d, w) -> save.accept(false))
                .setNegativeButton("取消", null)
                .show();
    }

    private void showFolderDialog() {
        if (!requireConsent()) return;
        LinearLayout form = new LinearLayout(activity);
        form.setOrientation(LinearLayout.VERTICAL);
        int pad = V2Ui.dp(activity, 18f);
        form.setPadding(pad, V2Ui.dp(activity, 8f), pad, 0);
        EditText pathInput = field(form, "本地或共享同步目录路径", "同步文件夹路径",
                InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        if (latestStatus != null && !latestStatus.folderPath.isEmpty()) {
            pathInput.setText(latestStatus.folderPath);
        }
        TextView hint = new TextView(activity);
        hint.setText("推荐使用下方“导出/导入快照”（系统文件选择器 SAF），无需授权目录路径即可与 Windows 2.0 离线互通。");
        hint.setTextSize(11f);
        hint.setTextColor(MUTED);
        hint.setPadding(0, V2Ui.dp(activity, 8f), 0, 0);
        form.addView(hint);
        new AlertDialog.Builder(activity)
                .setTitle("本地文件夹同步")
                .setView(form)
                .setPositiveButton("立即同步", (d, w) -> {
                    String folder = pathInput.getText().toString().trim();
                    if (folder.isEmpty()) return;
                    host.runSyncWork("folder", () -> {
                        ExReader2Core core = host.core();
                        if (core == null) return;
                        core.syncConfigure(true, ExReader2Core.SYNC_BACKEND_FOLDER, folder,
                                "", "", false, false);
                        runFolderSync(folder);
                    });
                })
                .setNegativeButton("取消", null)
                .show();
    }

    private void confirmDisconnect() {
        new AlertDialog.Builder(activity)
                .setTitle("断开并清除同步凭据？")
                .setMessage("将清除同步地址、基线快照、冲突记录及 Keystore 凭据。本机书籍、批注与阅读记录全部保留。")
                .setPositiveButton("断开并清除", (d, w) -> host.runSyncWork("disconnect", () -> {
                    ExReader2Core core = host.core();
                    if (core == null) return;
                    ExReader2Core.SyncStatus before = core.syncStatus();
                    host.credentials().forget(before.accountId);
                    core.syncDisconnect();
                }))
                .setNegativeButton("取消", null)
                .show();
    }

    private void runFolderSync(String folderPath) {
        ExReader2Core core = host.core();
        if (core == null) return;
        core.syncRunFolder(folderPath, System.currentTimeMillis());
    }

    void cancelTransport() {
        V2DavTransport active = activeTransport;
        if (active != null) active.cancel();
    }

    private void runWebDavSync(String url, String username, String accountId) {
        ExReader2Core core = host.core();
        if (core == null) return;
        byte[] auth = host.credentials().load(accountId, url, username);
        V2DavTransport transport = new V2DavTransport(url, auth, false);
        Arrays.fill(auth, (byte) 0);
        activeTransport = transport;
        try {
            core.syncRunDav(url, username, transport, System.currentTimeMillis(), false);
        } finally {
            activeTransport = null;
            transport.clearCredentials();
        }
    }

    private EditText field(LinearLayout parent, String hint, String desc, int type) {
        EditText input = new EditText(activity);
        input.setSingleLine(true);
        input.setHint(hint);
        input.setContentDescription(desc);
        input.setInputType(type);
        input.setSaveEnabled(false);
        input.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        parent.addView(input);
        return input;
    }

    private Button actionButton(LinearLayout parent, String label, String desc,
                                boolean primary, Runnable action) {
        Button button = new Button(activity);
        button.setText(label);
        button.setContentDescription(desc);
        button.setAllCaps(false);
        button.setTextSize(13f);
        if (primary) {
            V2Ui.rounded(button, ACCENT_TEAL, 0, 0, 12f);
            button.setTextColor(0xFFFFFFFF);
        } else {
            V2Ui.rounded(button, CARD, BORDER, 1, 12f);
            button.setTextColor(INK);
        }
        button.setOnClickListener(v -> action.run());
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        params.setMargins(0, V2Ui.dp(activity, 4f), 0, V2Ui.dp(activity, 4f));
        parent.addView(button, params);
        return button;
    }

    private Button inlineButton(LinearLayout parent, String label, String desc,
                                boolean primary, Runnable action, boolean addEndGap) {
        Button button = new Button(activity);
        button.setText(label);
        button.setContentDescription(desc);
        button.setAllCaps(false);
        button.setTextSize(13f);
        button.setGravity(Gravity.CENTER);
        if (primary) {
            V2Ui.rounded(button, ACCENT_TEAL, 0, 0, 12f);
            button.setTextColor(0xFFFFFFFF);
        } else {
            V2Ui.rounded(button, CARD, BORDER, 1, 12f);
            button.setTextColor(INK);
        }
        button.setOnClickListener(v -> action.run());
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f);
        if (addEndGap) params.setMargins(0, 0, V2Ui.dp(activity, 6f), 0);
        parent.addView(button, params);
        return button;
    }
}
