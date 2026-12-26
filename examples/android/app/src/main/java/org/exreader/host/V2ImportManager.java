// SPDX-License-Identifier: MIT
package org.exreader.host;

import android.content.Context;
import android.content.Intent;
import android.os.Handler;
import android.os.Looper;

import org.exreader.importentry.ImportEntry;
import org.exreader.importentry.ImportError;
import org.exreader.importentry.ImportOwner;
import org.exreader.importentry.ImportTicket;
import org.exreader.importentry.ReadyRequest;

import java.io.File;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Process-scoped SAF/Intent staging for the EXReader 2.0 entry point. It reuses
 * the existing reviewed ImportEntry copier (content sniffing, bounded 64 KiB copy,
 * stalled-provider handling and cross-process staging lock) while keeping its
 * private staging tree separate from the older host activity.
 */
final class V2ImportManager implements ImportOwner {
    private static V2ImportManager instance;

    static synchronized V2ImportManager get(Context context) {
        if (instance == null) instance = new V2ImportManager(context.getApplicationContext());
        return instance;
    }

    private final Handler main = new Handler(Looper.getMainLooper());
    private final ExecutorService files = Executors.newSingleThreadExecutor(r -> {
        Thread thread = new Thread(r, "exr2-import-files");
        thread.setDaemon(true);
        return thread;
    });
    private final List<Intent> waiting = new ArrayList<>();
    private final List<ReadyRequest> pending = new ArrayList<>();
    private final List<ImportTicket> tickets = new ArrayList<>();
    private final Set<ImportTicket> discardReady = new HashSet<>();
    private ImportEntry entry;
    private ExReader2Activity owner, runningOwner;
    private ReadyRequest running;
    private boolean blocked;
    private String failure;

    private V2ImportManager(Context context) {
        files.execute(() -> {
            try {
                ImportEntry opened = ImportEntry.create(context,
                        new File(context.getFilesDir(), "v2-incoming"), main::post, this);
                List<ReadyRequest> recovered = opened.pendingReady();
                main.post(() -> {
                    entry = opened;
                    pending.addAll(recovered);
                    for (Intent intent : waiting) tickets.addAll(entry.submit(intent));
                    waiting.clear();
                    notifyCopying();
                    pump();
                });
            } catch (Exception error) {
                main.post(() -> {
                    failure = "导入暂存不可用，请重试";
                    waiting.clear();
                    notifyCopying();
                    notifyStatus(failure);
                });
            }
        });
    }

    void attach(ExReader2Activity activity) {
        owner = activity;
        blocked = false;
        notifyCopying();
        if (failure != null) notifyStatus(failure);
        pump();
    }

    void detach(ExReader2Activity activity) {
        if (owner == activity) owner = null;
    }

    void submit(Intent intent) {
        if (failure != null) {
            notifyStatus(failure);
            return;
        }
        blocked = false;
        if (entry == null) {
            if (waiting.size() >= 8) {
                notifyStatus("导入队列已满，请稍后再试");
                return;
            }
            waiting.add(new Intent(intent));
        } else {
            tickets.addAll(entry.submit(intent));
        }
        notifyCopying();
        notifyStatus("正在复制所选书籍到应用私有存储…");
        pump();
    }

    void cancelStaging() {
        for (ImportTicket ticket : tickets) {
            if (!ticket.cancel() && ticket.state() == ImportTicket.State.COMMITTED)
                discardReady.add(ticket);
        }
        waiting.clear();
        for (ReadyRequest request : new ArrayList<>(pending)) {
            if (request != running) {
                pending.remove(request);
                files.execute(() -> entry.release(request));
            }
        }
        notifyCopying();
    }

    boolean isCopying() {
        return !waiting.isEmpty() || !tickets.isEmpty();
    }

    void retry() {
        blocked = false;
        pump();
    }

    void pump() {
        if (owner == null || entry == null || running != null || blocked || pending.isEmpty()) return;
        ReadyRequest next = pending.get(0);
        running = next;
        runningOwner = owner;
        if (!owner.importReady(next)) {
            running = null;
            runningOwner = null;
        }
    }

    void completed(ExReader2Activity activity, ReadyRequest request, boolean release, boolean retry) {
        main.post(() -> {
            if (running != request || runningOwner != activity) return;
            running = null;
            runningOwner = null;
            if (release) {
                pending.remove(request);
                files.execute(() -> entry.release(request));
            } else if (!retry) {
                blocked = true;
            }
            if (retry && owner == activity) return;
            pump();
        });
    }

    @Override public void onReady(ImportTicket ticket, ReadyRequest request) {
        tickets.remove(ticket);
        if (discardReady.remove(ticket)) {
            files.execute(() -> entry.release(request));
            notifyStatus("已取消导入");
        } else {
            pending.add(request);
        }
        notifyCopying();
        pump();
    }

    @Override public void onFailed(ImportTicket ticket, ImportError error) {
        tickets.remove(ticket);
        discardReady.remove(ticket);
        notifyCopying();
        notifyStatus(error.code() == ImportError.Code.CANCELLED
                ? "已取消导入"
                : "导入失败：" + importErrorText(error));
        pump();
    }

    private static String importErrorText(ImportError error) {
        switch (error.code()) {
            case UNSUPPORTED_FORMAT: return "不支持的文件格式，或文件内容与扩展名不符";
            case LIMIT: return "文件超过大小上限";
            case EMPTY: return "所选文件为空";
            case PERMISSION: return "没有读取该文件的权限";
            case BACKLOG: return "一次选择的文件过多";
            case ARGUMENT: return "文件来源无效";
            default: return "无法读取所选文件";
        }
    }

    private void notifyCopying() {
        if (owner != null) owner.importCopying(isCopying());
    }

    private void notifyStatus(String text) {
        if (owner != null) owner.importStatus(text);
    }
}
