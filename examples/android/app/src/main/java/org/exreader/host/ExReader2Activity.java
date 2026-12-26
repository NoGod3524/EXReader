// SPDX-License-Identifier: MIT
package org.exreader.host;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.res.ColorStateList;
import android.content.res.Configuration;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Rect;
import android.graphics.RectF;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.provider.DocumentsContract;
import android.provider.OpenableColumns;
import android.speech.tts.TextToSpeech;
import android.speech.tts.UtteranceProgressListener;
import android.text.Editable;
import android.text.InputFilter;
import android.text.InputType;
import android.text.TextWatcher;
import android.util.Log;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.Window;
import android.view.WindowManager;
import android.view.inputmethod.InputMethodManager;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.GridView;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.SeekBar;
import android.widget.TextView;
import android.widget.Toast;

import org.exreader.EXReader;
import org.exreader.importentry.ImportEntry;
import org.exreader.importentry.ReadyRequest;
import org.json.JSONArray;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.Date;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.TimeZone;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.function.Consumer;

/**
 * Production EXReader 2.0 Android entry point. The C++20 shared client core owns
 * settings, library metadata, bookmarks/annotations, statistics, comic decisions
 * and export formatting; the reviewed host/product libraries keep owning all SDK
 * document access, rendering and SQLite stores on a single worker thread.
 */
public final class ExReader2Activity extends Activity
        implements ReaderView.Listener, SearchPanel.Host, NavigationPanel.Host,
        SyncController.Host, V2TypographyDialog.Host {
    private static final String TAG = "EXR2";
    private static final String PREFS = "exreader2";
    private static final int REQUEST_IMPORT = 1201;
    private static final int REQUEST_CREATE = 1202;
    private static final int REQUEST_IMPORT_SYNC = 1203;
    private static final String DOWNLOADS_URI =
            "content://com.android.externalstorage.documents/document/primary%3ADownload";
    private static final String[] THEME_NAMES = {"纸感", "日间", "护眼", "夜间", "跟随系统"};
    private static final long IDLE_LIMIT_MS = 120_000L;
    private static final long MAX_TICK_DELTA_MS = 15_000L;
    // Native AlertDialogs stay on the light platform dialog surface, so custom
    // dialog content uses fixed readable ink independent of the reader theme.
    private static final int DIALOG_INK = 0xFF2B2722;
    private static final int DIALOG_MUTED = 0xFF746C61;
    private static final int DIALOG_CARD = 0xFFFFFFFF;
    private static final int DIALOG_BORDER = 0xFFE0D8CA;
    private static final int DIALOG_ACCENT = 0xFFB6873B;

    private final Handler ui = new Handler(Looper.getMainLooper());
    private ExecutorService worker;
    private SharedPreferences prefs;
    private volatile boolean destroyed;
    private boolean resumed;
    private ExReader2Core core;
    private BookStore store;
    private volatile ExReader2Core.Snapshot snapshot;
    private volatile ExReader2Core.Settings latestSettings = new ExReader2Core.Settings();
    private ExReader2Core.Settings displayedSettings = new ExReader2Core.Settings();
    private ExReader2Core.Palette palette = ExReader2Core.palette(0, false);
    private V2ImportManager imports;
    private V2ShelfAdapter adapter;

    private FrameLayout root, sortSlot;
    private LinearLayout shelfPanel, readerPanel, filterRow, selectionBar, readerActions;
    private GridView bookGrid;
    private LinearLayout emptyState;
    private TextView brand, versionBadge, statsButton, syncButton, moreButton, shelfSummary,
            shelfStatus, emptyTitle, emptyBody, emptySupport, readerTitle, readerSubtitle,
            backButton, typographyButton, searchButton, readerMore, pageLabel, readerStatus,
            emptyReader, selectionPreview, readerEmpty, actionSelect, actionToc, actionBookmark,
            actionAnnotations, actionZoomOut, actionZoomIn, actionSpeak, actionFullscreen,
            actionComic;
    private EditText shelfSearch;
    private Button importButton, emptyImport, copySelection, highlightSelection, noteSelection,
            cancelSelection, prevPage, nextPage;
    private ReaderView readerView;
    private ProgressBar loading;
    private V2EmptyArtView emptyArt;

    // UI-visible current book/page state (only mutated on the UI thread).
    private boolean readerVisible;
    private boolean currentBounded;
    private String activeBookKey = "", activeBookTitle = "", activeBookFormat = "";
    private long activeSdkId;
    private ExReader2Core.Book currentCoreBook;
    private NativeLibrary.Book currentSdkBook;
    private PageSnapshot current;
    private ReadingPreferences currentPreferences;
    private int[] currentSpread = new int[0];
    private ExReader2Core.Annotation jumpAnnotation;

    // Worker-owned SDK/book state.
    private ReflowSession reflow;
    private FixedSession fixed;
    private boolean largeActive, largeTextAllowed, allowPageNotes = true;
    private NativeLarge.Search largeSearch;
    private String sessionBookKey = "", sessionTitle = "", sessionFormat = "";
    private NativeLibrary.Book sessionSdkBook;
    private boolean sessionBounded;
    private int[] sessionSpread = new int[0];
    private ReadingPreferences sessionPreferences;
    private final Map<Integer, Boolean> comicWideCache = new HashMap<>();
    private byte[] fontCache;
    private NativeSearch search;
    private NativeNavigation navigation;
    private SearchPanel searchPanel;
    private NavigationPanel navigationPanel;
    private SyncPanel syncPanel;
    private V2SyncDialog v2SyncDialog;
    private V2SyncCredentials syncCredentials;
    private ExecutorService syncExecutor;
    private volatile boolean syncBusy;

    // Operation state.
    private long generation;
    private HostTask activeTask;
    private boolean pageBusy;

    // Shelf state.
    private int shelfFilter = ExReader2Core.FILTER_ALL;
    private int shelfSort = ExReader2Core.SORT_RECENT_OPENED;
    private boolean shelfAscending = false;
    private String shelfQuery = "";
    private final List<TextView> filterChips = new ArrayList<>();
    private TextView sortChip;
    private Runnable pendingQuery;
    private final Map<String, Bitmap> coverMemory = new ConcurrentHashMap<>();
    private final Set<String> coverFailed = Collections.synchronizedSet(new HashSet<>());
    private boolean coverTaskRunning;
    private boolean coverRefreshPending;

    // Theme colors (UI thread).
    private int colorForeground = 0xFF2B2722, colorBackground = 0xFFF5F0E4;
    private int colorMuted = 0xFF746C61, colorCard = 0xFFFFFFFF, colorBorder = 0xFFE5DDCF;
    private int colorAccent = 0xFFB6873B, colorTeal = 0xFF1E6B73;
    private boolean themeDark;

    // Reading timer.
    private boolean tickerPosted;
    private long lastTickMono, lastActivityMono, pendingMs;
    private final Runnable readingTicker = new Runnable() {
        @Override public void run() {
            tickerPosted = false;
            if (!readerVisible || !resumed || destroyed) return;
            long nowMono = SystemClock.elapsedRealtime();
            long nowWall = System.currentTimeMillis();
            long delta = nowMono - lastTickMono;
            boolean eligible = readingEligible() && delta > 0 && delta <= MAX_TICK_DELTA_MS
                    && nowMono - lastActivityMono <= IDLE_LIMIT_MS;
            lastTickMono = nowMono;
            if (eligible) pendingMs += delta;
            if (pendingMs >= 1000 && eligible) {
                long seconds = pendingMs / 1000;
                pendingMs %= 1000;
                enqueueStats(seconds, 0);
            }
            if (readerVisible && resumed && !destroyed) {
                tickerPosted = true;
                ui.postDelayed(this, 5000);
            }
        }
    };

    // Local TTS.
    private TextToSpeech tts;
    private boolean ttsReady, ttsSpeaking;
    private String ttsPendingText;

    // Deliberate SAF export.
    private File pendingExport;
    private boolean immersive;

    @Override protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        destroyed = false;
        prefs = getSharedPreferences(PREFS, MODE_PRIVATE);
        setContentView(R.layout.activity_exreader2);
        bindViews();
        configureUiDefaults();
        wireStaticActions();
        searchPanel = new SearchPanel(this, this);
        navigationPanel = new NavigationPanel(this, this);
        if (BuildConfig.READER_SYNC) syncPanel = new SyncPanel(this, this);
        syncCredentials = new V2SyncCredentials(getApplicationContext());
        syncExecutor = Executors.newSingleThreadExecutor(runnable -> {
            Thread thread = new Thread(runnable, "exr2-sync-worker");
            thread.setDaemon(true);
            return thread;
        });
        v2SyncDialog = new V2SyncDialog(this, new V2SyncDialog.Host() {
            @Override public ExReader2Core core() { return core; }
            @Override public boolean saveHistoryEnabled() {
                ExReader2Core.Snapshot s = snapshot;
                return s == null || s.settings.saveHistory;
            }
            @Override public V2SyncCredentials credentials() { return syncCredentials; }
            @Override public void runSyncWork(String label, Runnable task) {
                executeSyncWork(label, task);
            }
            @Override public void cancelActiveSync() {
                if (core != null) core.syncCancel();
                if (v2SyncDialog != null) v2SyncDialog.cancelTransport();
                setShelfStatus("正在取消同步…");
            }
            @Override public void exportOfflineSnapshot() { exportSyncSnapshotViaSaf(); }
            @Override public void importOfflineSnapshot() { importSyncSnapshotViaSaf(); }
            @Override public void openLegacyCloudSync() {
                if (syncPanel != null) syncPanel.show();
                else setShelfStatus("当前构建未包含旧版云盘书库模块");
            }
            @Override public boolean hasLegacyCloudSync() { return syncPanel != null; }
        });
        worker = Executors.newSingleThreadExecutor(runnable -> {
            Thread thread = new Thread(runnable, "exr2-client-worker");
            thread.setDaemon(true);
            return thread;
        });
        imports = V2ImportManager.get(this);
        worker.execute(() -> {
            try {
                core = new ExReader2Core(new File(getFilesDir(), "client2"));
                ExReader2Core.Snapshot loaded = core.snapshot();
                snapshot = loaded;
                latestSettings = loaded.settings.copy();
                store = new BookStore(getApplicationContext(), new File(getFilesDir(), "library.db"));
                cleanImportTemps();
                postUi(() -> {
                    displayedSettings = loaded.settings.copy();
                    applyTheme();
                    imports.attach(this);
                    if (loaded.corrupt && !loaded.notice.isEmpty()) setShelfStatus(loaded.notice);
                    loadShelf(shelfQuery);
                    requestNextCover();
                });
            } catch (Throwable error) {
                postUi(() -> {
                    setShelfStatus("无法打开书库：" + errorText(error));
                    imports.attach(this);
                    imports.pump();
                });
            }
        });
        if (savedInstanceState == null) routeImport(getIntent());
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        routeImport(intent);
    }

    private void bindViews() {
        root = findViewById(R.id.ex2_root);
        sortSlot = findViewById(R.id.ex2_sort_slot);
        shelfPanel = findViewById(R.id.ex2_shelf_panel);
        readerPanel = findViewById(R.id.ex2_reader_panel);
        filterRow = findViewById(R.id.ex2_filter_row);
        selectionBar = findViewById(R.id.ex2_selection_bar);
        readerActions = findViewById(R.id.ex2_reader_actions);
        bookGrid = findViewById(R.id.ex2_book_grid);
        emptyState = findViewById(R.id.ex2_empty_state);
        brand = findViewById(R.id.ex2_brand);
        versionBadge = findViewById(R.id.ex2_version_badge);
        statsButton = findViewById(R.id.ex2_stats_button);
        syncButton = findViewById(R.id.ex2_sync_button);
        moreButton = findViewById(R.id.ex2_more_button);
        shelfSummary = findViewById(R.id.ex2_shelf_summary);
        shelfStatus = findViewById(R.id.ex2_shelf_status);
        shelfSearch = findViewById(R.id.ex2_shelf_search);
        emptyTitle = findViewById(R.id.ex2_empty_title);
        emptyBody = findViewById(R.id.ex2_empty_body);
        emptySupport = findViewById(R.id.ex2_empty_support);
        emptyArt = findViewById(R.id.ex2_empty_art);
        emptyImport = findViewById(R.id.ex2_empty_import);
        importButton = findViewById(R.id.ex2_import_button);
        readerTitle = findViewById(R.id.ex2_reader_title);
        readerSubtitle = findViewById(R.id.ex2_reader_subtitle);
        backButton = findViewById(R.id.ex2_back_button);
        typographyButton = findViewById(R.id.ex2_typography_button);
        searchButton = findViewById(R.id.ex2_search_button);
        readerMore = findViewById(R.id.ex2_reader_more);
        readerView = findViewById(R.id.ex2_reader_view);
        loading = findViewById(R.id.ex2_loading);
        emptyReader = findViewById(R.id.ex2_reader_empty);
        readerEmpty = emptyReader;
        selectionPreview = findViewById(R.id.ex2_selection_preview);
        copySelection = findViewById(R.id.ex2_selection_copy);
        highlightSelection = findViewById(R.id.ex2_selection_highlight);
        noteSelection = findViewById(R.id.ex2_selection_note);
        cancelSelection = findViewById(R.id.ex2_selection_cancel);
        pageLabel = findViewById(R.id.ex2_page_label);
        readerStatus = findViewById(R.id.ex2_reader_status);
        prevPage = findViewById(R.id.ex2_prev_page);
        nextPage = findViewById(R.id.ex2_next_page);
        readerView.setListener(this);
        buildFilterChips();
        buildReaderActions();
        adapter = new V2ShelfAdapter(this, new V2ShelfAdapter.Listener() {
            @Override public void onOpenBook(ExReader2Core.Book book) {
                openBook(book);
            }
            @Override public void onBookLongPress(ExReader2Core.Book book) {
                showBookMenu(book);
            }
        });
        bookGrid.setAdapter(adapter);
    }

    private void configureUiDefaults() {
        versionBadge.setText("2.0");
        shelfSearch.setHint("搜索书名、作者或格式");
    }

    private void buildFilterChips() {
        String[] names = {"全部", "在读", "收藏", "已读完"};
        filterRow.removeAllViews();
        filterChips.clear();
        for (int i = 0; i < names.length; i++) {
            final int value = i;
            TextView chip = new TextView(this);
            chip.setText(names[i]);
            chip.setTextSize(13f);
            chip.setContentDescription("筛选：" + names[i]);
            LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT, V2Ui.dp(this, 34f));
            params.setMargins(0, 0, V2Ui.dp(this, 6f), 0);
            filterRow.addView(chip, params);
            chip.setOnClickListener(v -> {
                if (shelfFilter == value) return;
                shelfFilter = value;
                styleFilterChips();
                loadShelf(shelfQuery);
            });
            filterChips.add(chip);
        }
        sortChip = new TextView(this);
        sortChip.setTextSize(12.5f);
        sortChip.setMaxLines(1);
        sortChip.setEllipsize(android.text.TextUtils.TruncateAt.END);
        sortChip.setContentDescription("排序方式");
        if (sortSlot != null) {
            sortSlot.removeAllViews();
            sortSlot.addView(sortChip, new FrameLayout.LayoutParams(
                    FrameLayout.LayoutParams.WRAP_CONTENT, V2Ui.dp(this, 32f)));
        } else {
            LinearLayout.LayoutParams sortParams = new LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT, V2Ui.dp(this, 34f));
            sortParams.setMargins(V2Ui.dp(this, 10f), 0, 0, 0);
            filterRow.addView(sortChip, sortParams);
        }
        sortChip.setOnClickListener(v -> showSortDialog());
        updateSortChip();
        styleFilterChips();
    }

    private void styleFilterChips() {
        for (int i = 0; i < filterChips.size(); i++) {
            TextView chip = filterChips.get(i);
            boolean active = i == shelfFilter;
            if (active) V2Ui.pill(chip, colorForeground, colorBackground, 0);
            else V2Ui.pill(chip, V2Ui.alpha(colorForeground, 18), colorForeground, 0);
            chip.setPadding(V2Ui.dp(this, 12f), 0, V2Ui.dp(this, 12f), 0);
        }
        if (sortChip != null) {
            V2Ui.pill(sortChip, V2Ui.alpha(colorTeal, themeDark ? 54 : 28), colorForeground, 0);
            sortChip.setPadding(V2Ui.dp(this, 11f), 0, V2Ui.dp(this, 11f), 0);
            sortChip.setMinHeight(V2Ui.dp(this, 32f));
            updateSortChip();
        }
    }

    private static final String[] SORT_LABELS = {"最近阅读", "最近添加", "书名", "阅读进度"};

    private void updateSortChip() {
        if (sortChip == null) return;
        sortChip.setText("排序：" + SORT_LABELS[Math.max(0, Math.min(3, shelfSort))]
                + (shelfAscending ? " ↑" : " ↓"));
    }

    private void showSortDialog() {
        String[] options = new String[8];
        for (int sort = 0; sort < 4; sort++) {
            options[sort * 2] = SORT_LABELS[sort] + " · 降序";
            options[sort * 2 + 1] = SORT_LABELS[sort] + " · 升序";
        }
        int checked = shelfSort * 2 + (shelfAscending ? 1 : 0);
        new AlertDialog.Builder(this).setTitle("书架排序")
                .setSingleChoiceItems(options, checked, (dialog, which) -> {
                    shelfSort = which / 2;
                    shelfAscending = (which % 2) == 1;
                    updateSortChip();
                    loadShelf(shelfQuery);
                    dialog.dismiss();
                })
                .setNegativeButton("取消", null).show();
    }

    private TextView actionChip(String label, String description, View.OnClickListener click) {
        TextView chip = new TextView(this);
        chip.setText(label);
        chip.setTextSize(12f);
        chip.setContentDescription(description);
        chip.setOnClickListener(click);
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT, V2Ui.dp(this, 38f));
        params.setMargins(0, 0, V2Ui.dp(this, 6f), 0);
        readerActions.addView(chip, params);
        return chip;
    }

    private void buildReaderActions() {
        readerActions.removeAllViews();
        actionSelect = actionChip("选字", "选择文字", v -> toggleSelectMode());
        actionToc = actionChip("目录", "打开目录", v -> openDirectory());
        actionBookmark = actionChip("书签", "添加书签", v -> addBookmark());
        actionAnnotations = actionChip("标注", "书签与批注", v -> showAnnotations());
        actionZoomOut = actionChip("缩小", "缩小", v -> changeScale(-1));
        actionZoomIn = actionChip("放大", "放大", v -> changeScale(1));
        actionSpeak = actionChip("朗读", "朗读当前页", v -> toggleSpeech());
        actionFullscreen = actionChip("全屏", "切换全屏", v -> toggleFullscreen());
        actionComic = actionChip("漫画版式", "漫画版式与裁边", v -> showComicDialog());
        styleReaderActions();
    }

    private void styleReaderActions() {
        List<TextView> chips = Arrays.asList(actionSelect, actionToc, actionBookmark,
                actionAnnotations, actionZoomOut, actionZoomIn, actionSpeak, actionFullscreen,
                actionComic);
        for (TextView chip : chips) {
            if (chip == null) continue;
            V2Ui.pill(chip, V2Ui.alpha(colorForeground, themeDark ? 26 : 16), colorForeground, 0);
            chip.setPadding(V2Ui.dp(this, 10f), 0, V2Ui.dp(this, 10f), 0);
        }
    }

    private void wireStaticActions() {
        importButton.setOnClickListener(v -> {
            if (imports.isCopying()) {
                imports.cancelStaging();
                setShelfStatus(imports.isCopying() ? "正在取消导入…" : "已取消导入");
            } else if (!pageBusy) {
                startImport();
            }
        });
        emptyImport.setOnClickListener(v -> {
            if (!pageBusy) startImport();
        });
        statsButton.setOnClickListener(v -> openStats());
        syncButton.setOnClickListener(v -> openCrossDeviceSync());
        moreButton.setOnClickListener(v -> showShelfMoreMenu());
        backButton.setOnClickListener(v -> leaveReader());
        typographyButton.setOnClickListener(v -> {
            if (snapshot == null) return;
            new V2TypographyDialog(this, this).show();
        });
        searchButton.setOnClickListener(v -> {
            if (current == null || pageBusy) return;
            if (largeActive && !largeTextAllowed) {
                setReaderStatus("当前文档不提供可搜索的文字");
            } else if (!BuildConfig.READER_SEARCH) {
                setReaderStatus("当前构建未包含书内搜索模块");
            } else if (activeBookFormat.equals("cbz")) {
                setReaderStatus("CBZ 漫画为图像阅读，不支持文字搜索");
            } else if (activeBookFormat.equals("ppt") || activeBookFormat.equals("pptx")) {
                setReaderStatus("PPT/PPTX 演示文稿为固定版式渲染，不支持文字搜索");
            } else {
                searchPanel.show(activeSdkId);
            }
        });
        readerMore.setOnClickListener(v -> {
            if (current == null || pageBusy) return;
            showReaderMoreMenu();
        });
        prevPage.setOnClickListener(v -> turnPage(-1));
        nextPage.setOnClickListener(v -> turnPage(1));
        copySelection.setOnClickListener(v -> copySelection());
        highlightSelection.setOnClickListener(v -> chooseHighlightColor());
        noteSelection.setOnClickListener(v -> showAnnotationEditor());
        cancelSelection.setOnClickListener(v -> readerView.setSelectMode(false));
        shelfSearch.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) { }
            @Override public void onTextChanged(CharSequence s, int start, int before, int count) { }
            @Override public void afterTextChanged(Editable s) {
                String value = s == null ? "" : s.toString();
                if (value.equals(shelfQuery)) return;
                shelfQuery = value;
                if (pendingQuery != null) ui.removeCallbacks(pendingQuery);
                pendingQuery = () -> loadShelf(shelfQuery);
                ui.postDelayed(pendingQuery, 160);
            }
        });
    }

    @Override protected void onResume() {
        super.onResume();
        resumed = true;
        if (readerVisible && !tickerPosted) startTicker();
    }

    @Override protected void onPause() {
        flushReadingTime();
        resumed = false;
        stopTicker();
        super.onPause();
    }

    @Override protected void onStop() {
        stopSpeech();
        if (syncPanel != null) syncPanel.background();
        super.onStop();
    }

    @Override public void onBackPressed() {
        if (readerVisible) {
            leaveReader();
            return;
        }
        super.onBackPressed();
    }

    @Override protected void onDestroy() {
        flushReadingTime();
        destroyed = true;
        stopTicker();
        stopSpeech();
        if (tts != null) {
            tts.shutdown();
            tts = null;
            ttsReady = false;
        }
        if (searchPanel != null) searchPanel.close();
        if (navigationPanel != null) navigationPanel.close();
        if (syncPanel != null) syncPanel.close();
        if (v2SyncDialog != null) {
            v2SyncDialog.cancelTransport();
            v2SyncDialog.dismiss();
        }
        if (syncCredentials != null) syncCredentials.clearMemory();
        if (core != null) core.syncCancel();
        final ExecutorService syncSvc = syncExecutor;
        syncExecutor = null;
        if (syncSvc != null) syncSvc.shutdownNow();
        if (imports != null) imports.detach(this);
        if (activeTask != null) activeTask.cancel();
        ++generation;
        final ExecutorService service = worker;
        worker = null;
        if (service != null) {
            service.execute(() -> {
                closeAllSessionsLocked();
                if (core != null) {
                    core.close();
                    core = null;
                }
                if (store != null) {
                    store.close();
                    store = null;
                }
            });
            service.shutdown();
        }
        super.onDestroy();
    }

    private void postUi(Runnable action) {
        ui.post(() -> {
            if (destroyed) return;
            try {
                action.run();
            } catch (Throwable error) {
                Log.e(TAG, "UI action failed: " + errorText(error), error);
            }
        });
    }

    private static String errorText(Throwable error) {
        if (error == null) return "未知错误";
        if (error instanceof HostTask.Cancelled) return "操作已取消";
        if (error instanceof NativeSearch.Failure) {
            String message = error.getMessage();
            return message == null || message.isEmpty() ? "搜索不可用" : message;
        }
        String message = error.getMessage();
        if (error instanceof org.exreader.EXReaderException) {
            int code = ((org.exreader.EXReaderException) error).code;
            return (message == null || message.isEmpty() ? "文档引擎错误" : message) + "（代码 " + code + "）";
        }
        return message == null || message.isEmpty() ? error.getClass().getSimpleName() : message;
    }

    private static String safeClip(String value, int maxCodePoints) {
        if (value == null) return "";
        if (value.codePointCount(0, value.length()) <= maxCodePoints) return value;
        return value.substring(0, value.offsetByCodePoints(0, maxCodePoints)) + "…";
    }

    private void setShelfStatus(String text) {
        String value = text == null ? "" : text;
        if (shelfStatus != null) {
            shelfStatus.setText(value);
            shelfStatus.setTooltipText(value.isEmpty() ? null : value);
        }
    }

    private void setReaderStatus(String text) {
        String value = text == null ? "" : text;
        if (readerStatus != null) {
            readerStatus.setText(value);
            readerStatus.setTooltipText(value.isEmpty() ? null : value);
        }
    }

    int systemDark() {
        return (getResources().getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK)
                == Configuration.UI_MODE_NIGHT_YES ? 1 : 0;
    }

    // ---- Theme -------------------------------------------------------------------------------

    private void applyTheme() {
        ExReader2Core.Settings settings = displayedSettings;
        palette = ExReader2Core.palette(settings.theme, systemDark() == 1);
        colorForeground = palette.foreground;
        colorBackground = palette.background;
        themeDark = palette.dark;
        colorCard = themeDark ? V2Ui.mix(colorBackground, 0xFFFFFFFF, 0.09f)
                : V2Ui.mix(colorBackground, 0xFFFFFFFF, 0.72f);
        colorMuted = V2Ui.mix(colorBackground, colorForeground, 0.56f);
        colorBorder = V2Ui.mix(colorBackground, colorForeground, 0.16f);
        colorAccent = themeDark ? 0xFFE2B65C : 0xFFB6873B;
        colorTeal = themeDark ? 0xFF76C9C0 : 0xFF1E6B73;
        root.setBackgroundColor(colorBackground);
        shelfPanel.setBackgroundColor(colorBackground);
        readerPanel.setBackgroundColor(colorBackground);
        brand.setTextColor(colorForeground);
        V2Ui.rounded(versionBadge, colorAccent, 0, 0, 10f);
        versionBadge.setTextColor(themeDark ? 0xFF1B1915 : 0xFFFFFFFF);
        styleTextAction(statsButton);
        styleTextAction(syncButton);
        styleTextAction(moreButton);
        styleTextAction(backButton);
        styleTextAction(typographyButton);
        styleTextAction(searchButton);
        styleTextAction(readerMore);
        shelfSummary.setTextColor(colorMuted);
        shelfStatus.setTextColor(colorMuted);
        readerStatus.setTextColor(colorMuted);
        pageLabel.setTextColor(colorMuted);
        readerTitle.setTextColor(colorForeground);
        readerSubtitle.setTextColor(colorMuted);
        emptyTitle.setTextColor(colorForeground);
        emptyBody.setTextColor(colorMuted);
        emptySupport.setTextColor(colorMuted);
        selectionPreview.setTextColor(colorForeground);
        readerEmpty.setTextColor(colorMuted);
        shelfSearch.setTextColor(colorForeground);
        shelfSearch.setHintTextColor(colorMuted);
        V2Ui.rounded(shelfSearch, colorCard, colorBorder, 1, 14f);
        shelfSearch.setPadding(V2Ui.dp(this, 14f), 0, V2Ui.dp(this, 14f), 0);
        shelfSearch.setHint("搜索书名、作者或格式");
        emptyArt.setPalette(colorForeground, colorAccent, colorBackground);
        V2Ui.rounded(shelfPanel, colorBackground, 0, 0, 0f);
        V2Ui.rounded(emptyImport, colorCard, colorBorder, 1, 18f);
        emptyImport.setTextColor(colorForeground);
        emptyImport.setAllCaps(false);
        V2Ui.rounded(importButton, colorTeal, 0, 0, 16f);
        importButton.setTextColor(Color.WHITE);
        importButton.setAllCaps(false);
        V2Ui.rounded(prevPage, colorCard, colorBorder, 1, 14f);
        prevPage.setTextColor(colorForeground);
        prevPage.setAllCaps(false);
        V2Ui.rounded(nextPage, colorTeal, 0, 0, 14f);
        nextPage.setTextColor(Color.WHITE);
        nextPage.setAllCaps(false);
        styleNeutral(copySelection);
        styleNeutral(highlightSelection);
        styleNeutral(noteSelection);
        styleNeutral(cancelSelection);
        V2Ui.rounded(selectionBar, colorCard, colorBorder, 1, 16f);
        V2Ui.rounded(readerPanel, colorBackground, 0, 0, 0f);
        readerView.setCanvasColor(colorBackground);
        adapter.setTheme(colorCard, colorForeground, colorMuted, colorBorder, colorAccent);
        styleFilterChips();
        styleReaderActions();
        getWindow().setStatusBarColor(colorBackground);
        getWindow().setNavigationBarColor(colorBackground);
        View decor = getWindow().getDecorView();
        int flags = decor.getSystemUiVisibility();
        if (themeDark) flags &= ~View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
        else flags |= View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
        decor.setSystemUiVisibility(flags);
    }

    private void styleTextAction(TextView view) {
        V2Ui.pill(view, V2Ui.alpha(colorForeground, themeDark ? 26 : 14), colorForeground, 0);
        view.setTextSize(14f);
    }

    private void styleNeutral(Button button) {
        V2Ui.rounded(button, colorCard, colorBorder, 1, 12f);
        button.setTextColor(colorForeground);
        button.setAllCaps(false);
    }

    private void styleDialogButton(Button button) {
        V2Ui.rounded(button, DIALOG_CARD, DIALOG_BORDER, 1, 12f);
        button.setTextColor(DIALOG_INK);
        button.setAllCaps(false);
    }

    private void onCoreSnapshotOnUi(ExReader2Core.Snapshot next) {
        if (next == null) return;
        snapshot = next;
        displayedSettings = next.settings.copy();
        applyTheme();
        if (readerVisible) {
            updatePageChrome();
            refreshRangeMarks();
        }
    }

    // ---- Shared client core settings ----------------------------------------------------------

    @Override public ExReader2Core.Settings currentSettings() {
        return snapshot == null ? new ExReader2Core.Settings() : snapshot.settings.copy();
    }

    @Override public boolean readerOpen() { return readerVisible && current != null; }

    @Override public boolean readerFixed() { return current != null && current.fixed; }

    @Override public boolean readerReflowThemeCapable() {
        return current != null && !current.fixed && (activeBookFormat.equals("txt")
                || activeBookFormat.equals("epub"));
    }

    private static byte[] colorBytes(int argb) {
        return new byte[]{(byte) ((argb >> 16) & 255), (byte) ((argb >> 8) & 255),
                (byte) (argb & 255), (byte) ((argb >>> 24) & 255)};
    }

    private ReadingPreferences readingPreferences(ExReader2Core.Settings settings) {
        ExReader2Core.Palette light = ExReader2Core.palette(
                settings.theme == 4 ? 0 : settings.theme, false);
        ExReader2Core.Palette dark = ExReader2Core.palette(
                settings.theme == 4 ? 3 : settings.theme, false);
        byte[] colors = new byte[16];
        System.arraycopy(colorBytes(light.foreground), 0, colors, 0, 4);
        System.arraycopy(colorBytes(light.background), 0, colors, 4, 4);
        System.arraycopy(colorBytes(dark.foreground), 0, colors, 8, 4);
        System.arraycopy(colorBytes(dark.background), 0, colors, 12, 4);
        int nativeTheme = settings.theme == 3 ? 2 : settings.theme == 4 ? 3 : 1;
        int direction = Math.max(1, Math.min(3, settings.direction + 1));
        return new ReadingPreferences(
                new float[]{settings.fontPoint, settings.linePercent / 100f,
                        settings.paragraphPoint, settings.marginPoint},
                new int[]{nativeTheme, direction, 1, settings.fixedZoomPercent}, colors);
    }

    @Override public void applySettings(final ExReader2Core.Settings requested) {
        if (worker == null || core == null) return;
        final ExReader2Core.Settings next = requested.copy();
        if (!readerVisible || current == null) {
            worker.execute(() -> {
                try {
                    ExReader2Core.Snapshot updated = core.setSettings(next);
                    ExReader2Core.Settings applied = updated.settings.copy();
                    latestSettings = applied;
                    postUi(() -> {
                        onCoreSnapshotOnUi(updated);
                        setShelfStatus("排版与主题已保存");
                    });
                } catch (Throwable error) {
                    postUi(() -> setShelfStatus("设置未保存：" + errorText(error)));
                }
            });
            return;
        }
        beginPageTask();
        final long taskGeneration = generation;
        final HostTask task = activeTask;
        final PageSnapshot frame = current;
        final NativeLibrary.Book sdkBook = currentSdkBook;
        final boolean bounded = currentBounded;
        final String path = sdkBook == null ? null : prefs.getString("v2_path_" + sdkBook.id, null);
        final float oldFont = sessionPreferences == null ? displayedSettings.fontPoint
                : sessionPreferences.font;
        worker.execute(() -> {
            PageLoad load = null;
            ReflowSession candidate = null;
            boolean transferred = false;
            try {
                task.check();
                if (sdkBook == null) throw new IOException("当前书籍已改变");
                if (frame.fixed) {
                    ReadingPreferences newPrefs = readingPreferences(next);
                    int[] newSpread = new int[0];
                    if (frame.bookId != (sdkBook == null ? 0 : sdkBook.id)) {
                        throw new IOException("当前书籍已改变");
                    }
                    if (sdkBook.format == NativeLibrary.FORMAT_CBZ) {
                        ComicLoad comic = buildComicLoad(fixed, next, frame.index,
                                sdkBook.id, task);
                        load = comic.load;
                        newSpread = comic.spread;
                    } else {
                    load = fixed.load(frame.index, next.fixedZoomPercent / 100f, task);
                    if (load != null) load.snapshot.sourceKey = frame.sourceKey;
                        if (load == null) throw new IOException("页面无法重新缩放");
                    }
                    final PageLoad ready = load;
                    final int[] spread = newSpread;
                    final ExReader2Core.Snapshot[] updated = new ExReader2Core.Snapshot[1];
                    task.commit(() -> {
                        updated[0] = core.setSettings(next);
                        if (updated[0] == null) throw new IOException("设置保存失败");
                        sessionPreferences = newPrefs;
                        sessionSpread = spread;
                        ready.accept();
                    });
                    ExReader2Core.Snapshot finalSnapshot = updated[0];
                    latestSettings = finalSnapshot.settings.copy();
                    transferred = true;
                    final PageSnapshot shown = load.snapshot;
                    postUi(() -> {
                        if (taskGeneration != generation) return;
                        finishTask(taskGeneration);
                        onCoreSnapshotOnUi(finalSnapshot);
                        currentSpread = spread;
                        readerView.setTurnPreferences(
                                Math.max(1, Math.min(3, finalSnapshot.settings.direction + 1)), 1);
                        applyPage(shown, null, false);
                        setReaderStatus("排版与主题已应用");
                    });
                } else {
                    ReadingControl control = new ReadingControl(task, null, "preferences-location", false);
                    ReadingCapture point = NativeReadingSdk.capture(store, frame, frame.start, frame.start,
                            fontBytes(), oldFont, path == null ? null : new File(path), task, control);
                    NativeReadingSdk.Match resolved = NativeReadingSdk.resolve(store, sdkBook.id, point,
                            fontBytes(), next.fontPoint, task, control);
                    if (!resolved.found() && resolved.state == NativeReadingSdk.AMBIGUOUS
                            && frame.end > frame.start) {
                        long limit = Math.min(frame.end, frame.start + 65536L);
                        long end = frame.end <= limit ? frame.end : frame.start;
                        if (frame.ends != null) {
                            for (long boundary : frame.ends) {
                                if (boundary > end && boundary <= limit) end = boundary;
                            }
                        }
                        if (end > frame.start) {
                            point = NativeReadingSdk.capture(store, frame, frame.start, end,
                                    fontBytes(), oldFont, path == null ? null : new File(path), task, control);
                            resolved = NativeReadingSdk.resolve(store, sdkBook.id, point,
                                    fontBytes(), next.fontPoint, task, control);
                        }
                    }
                    if (!resolved.found()) {
                        throw new IOException("当前位置无法在新排版中保持，设置未应用");
                    }
                    ReadingPreferences newPrefs = readingPreferences(next);
                    int format = sdkBook.format;
                    PageTheme pageTheme = PageTheme.sample(newPrefs, systemTheme(), next.originalColors)
                            .forFormat(format);
                    candidate = bounded
                            ? new ReflowSession(store, sdkBook.id, fontBytes(), newPrefs, pageTheme)
                            : new ReflowSession(sdkBook.id, path, fontBytes(), newPrefs, pageTheme);
                    load = candidate.seekReading(resolved, task);
                    if (load == null) throw new IOException("新排版中没有可显示页面，设置未应用");
                    load.snapshot.sourceKey = frame.sourceKey;
                    final ReflowSession nextReflow = candidate;
                    final PageLoad ready = load;
                    final ReadingPreferences newPrefsFinal = newPrefs;
                    final ExReader2Core.Snapshot[] updated = new ExReader2Core.Snapshot[1];
                    task.commit(() -> {
                        updated[0] = core.setSettings(next);
                        if (updated[0] == null) throw new IOException("设置保存失败");
                        ready.accept();
                        if (reflow != null) reflow.close();
                        reflow = nextReflow;
                        sessionPreferences = newPrefsFinal;
                    });
                    transferred = true;
                    latestSettings = updated[0].settings.copy();
                    final ExReader2Core.Snapshot finalSnapshot = updated[0];
                    final PageSnapshot shown = load.snapshot;
                    postUi(() -> {
                        if (taskGeneration != generation) return;
                        finishTask(taskGeneration);
                        onCoreSnapshotOnUi(finalSnapshot);
                        readerView.setTurnPreferences(
                                Math.max(1, Math.min(3, finalSnapshot.settings.direction + 1)), 1);
                        applyPage(shown, null, false);
                        setReaderStatus("排版与主题已应用");
                    });
                }
            } catch (Throwable error) {
                postUi(() -> {
                    if (taskGeneration != generation) return;
                    finishTask(taskGeneration);
                    setReaderStatus(errorText(error));
                });
            } finally {
                if (load != null) load.close();
                if (!transferred && candidate != null) candidate.close();
            }
        });
    }

    private int systemTheme() {
        return systemDark() == 1 ? 2 : 1;
    }

    private byte[] fontBytes() throws IOException {
        if (fontCache == null) {
            try (InputStream input = getAssets().open("Reader.otf");
                 ByteArrayOutputStream output = new ByteArrayOutputStream()) {
                byte[] buffer = new byte[65536];
                int count;
                while ((count = input.read(buffer)) > 0) output.write(buffer, 0, count);
                fontCache = output.toByteArray();
            }
        }
        if (fontCache.length == 0) throw new IOException("内置字体缺失");
        return fontCache;
    }

    private float fontSize() {
        return sessionPreferences == null ? displayedSettings.fontPoint : sessionPreferences.font;
    }

    // ---- Shelf --------------------------------------------------------------------------------

    private void loadShelf(final String query) {
        if (worker == null || core == null) return;
        final int filter = shelfFilter, sort = shelfSort;
        final boolean ascending = shelfAscending;
        worker.execute(() -> {
            try {
                if (snapshot == null) snapshot = core.snapshot();
                List<String> keys = core.queryShelf(filter, sort, ascending, query == null ? "" : query);
                ExReader2Core.Snapshot shown = snapshot;
                postUi(() -> applyShelf(keys, shown, query == null ? "" : query));
            } catch (Throwable error) {
                postUi(() -> setShelfStatus("书架读取失败：" + errorText(error)));
            }
        });
    }

    private void applyShelf(List<String> keys, ExReader2Core.Snapshot shown, String query) {
        if (shown == null) return;
        List<ExReader2Core.Book> books = new ArrayList<>();
        if (keys != null) {
            for (String key : keys) {
                ExReader2Core.Book book = shown.books.get(key);
                if (book != null) books.add(book);
            }
        }
        adapter.setBooks(books);
        boolean libraryEmpty = shown.books.isEmpty();
        boolean filteredEmpty = books.isEmpty();
        emptyState.setVisibility(filteredEmpty ? View.VISIBLE : View.GONE);
        bookGrid.setVisibility(filteredEmpty ? View.GONE : View.VISIBLE);
        if (libraryEmpty) {
            emptyTitle.setText("开始你的阅读");
            emptyBody.setText("导入本地 PDF、EPUB、CBZ、TXT 等书籍，封面、进度、书签和笔记都只保存在这台设备上。");
            emptyImport.setVisibility(View.VISIBLE);
            emptySupport.setVisibility(View.VISIBLE);
        } else {
            emptyTitle.setText("没有找到书籍");
            emptyBody.setText("试试更换筛选条件或搜索词。");
            emptyImport.setVisibility(View.GONE);
            emptySupport.setVisibility(View.VISIBLE);
        }
        int total = shown.books.size();
        String summary;
        if (libraryEmpty) summary = "我的书架 · 尚空";
        else if (!query.trim().isEmpty()) summary = "找到 " + books.size() + " 本 · 共 " + total + " 本";
        else if (shelfFilter == ExReader2Core.FILTER_ALL) summary = "我的书架 · " + total + " 本";
        else summary = "筛选结果 · " + books.size() + " 本";
        shelfSummary.setText(summary);
        if (displayedSettings == null || !displayedSettings.equals(shown.settings)) {
            onCoreSnapshotOnUi(shown);
        }
        requestNextCover();
    }

    private void showShelfMoreMenu() {
        String[] items = {"排版与主题", "支持的格式与限制", "隐私与本地数据", "关于 EXReader 2.0"};
        new AlertDialog.Builder(this).setTitle("更多").setItems(items, (dialog, which) -> {
            if (which == 0) new V2TypographyDialog(this, this).show();
            else if (which == 1) showSupportedFormats();
            else if (which == 2) showPrivacy();
            else showAbout();
        }).setNegativeButton("关闭", null).show();
    }

    private void showSupportedFormats() {
        StringBuilder text = new StringBuilder();
        text.append("当前版本支持以下 11 类本地格式（PDF、CBZ 上限 128 MiB，其他格式上限 32 MiB）：\n\n");
        text.append("超过 32 MiB 的 PDF、CBZ 按页读取，支持跳页和恢复进度。PDF 的搜索、选字和朗读取决于文字层和复制权限。\n\n");
        for (ExReader2Core.Spec spec : ExReader2Core.supportedFormats()) {
            text.append("· ").append(spec.label).append("（").append(spec.extensionText()).append("）");
            if (spec.fixed) text.append(" · 固定版式");
            else text.append(" · 流式排版");
            if (spec.pageTheme) text.append(" · 支持整页主题");
            if (!spec.searchable) text.append(" · 不支持文字搜索");
            text.append("\n");
        }
        text.append("\n说明：\n")
                .append("· PDF、CBZ、PPT/PPTX 固定页面保留原页配色；主题与排版重排应用于 TXT、EPUB 流式书页。\n")
                .append("· PPT/PPTX 演示文稿通过 SDK 3.42 固定版式引擎逐页渲染，支持翻页、缩放、书签、页面笔记与原件导出，暂不支持文字搜索与选字。\n")
                .append("· CBZ 漫画支持单页 / 双页跨页、左右翻向、首页单独显示与保守自动裁边；漫画为图像阅读，不支持文字搜索。\n")
                .append("· 支持常见别名：.htm/.xhtml（HTML）、.fbz（压缩 FB2）、.prc/.azw/.azw3/.kf8（MOBI/KF8）；不关联未识别的原始 .zip。\n")
                .append("· 扫描版 PDF 无文字层时不能选字、搜索或朗读。\n")
                .append("· 受保护/DRM 文档、DOC/XLS/ODT 等未列出格式不支持，不绕过任何保护。\n")
                .append("· 所有书籍、封面、进度、书签、批注和统计仅保存在应用私有目录。");
        new AlertDialog.Builder(this).setTitle("支持的格式与限制")
                .setMessage(text.toString()).setPositiveButton("知道了", null).show();
    }

    private void showPrivacy() {
        new AlertDialog.Builder(this).setTitle("隐私与本地数据")
                .setMessage("默认完全离线：启动、导入、阅读、排版、批注、统计、朗读和导出都不会自动联网。\n\n"
                        + "跨设备阅读记录同步（兼容 Windows 2.0 设备快照 schema v2）为显式授权功能："
                        + "仅在你明确勾选同意并主动点击同步后才会连接你填写的 HTTPS WebDAV 地址（拒绝重定向）；"
                        + "也可以完全离线通过系统文件选择器导出/导入快照文件。\n"
                        + "绝不上传书籍原文件、本地路径、文件名或密码；受限复制批注摘录自动脱敏。"
                        + "WebDAV 凭据与地址和用户名绑定，仅经 Android Keystore 保护保存或仅本次内存使用。"
                        + "旧版云盘书库与原件共享保持为独立可选入口。\n\n"
                        + "移除书架中的书籍只会删除书库索引及该书书签/批注记录；应用私有目录中的导入原件可由“导出原件”另存。")
                .setPositiveButton("知道了", null).show();
    }

    private void showAbout() {
        String sdk = "3.42.0";
        try { sdk = NativeLibrary.identity(); } catch (Throwable ignored) { }
        new AlertDialog.Builder(this).setTitle("关于 EXReader 2.0")
                .setMessage("EXReader Android 2.0.0\n排版与文档引擎：EXReader SDK " + sdk
                        + "\n客户端产品核心：C++20（版本 " + ExReader2Core.version() + "）"
                        + "\n\n本地优先的阅读器：PDF、EPUB、CBZ、TXT、HTML、FB2、DOCX、RTF、MOBI、PPT、PPTX（含 .htm/.xhtml/.fbz/.prc/.azw/.azw3/.kf8）。")
                .setPositiveButton("关闭", null).show();
    }

    // ---- Import -------------------------------------------------------------------------------

    private void startImport() {
        Intent intent = ImportEntry.pickerIntent(true);
        intent.putExtra(DocumentsContract.EXTRA_INITIAL_URI, Uri.parse(DOWNLOADS_URI));
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
        try {
            startActivityForResult(intent, REQUEST_IMPORT);
        } catch (ActivityNotFoundException error) {
            setShelfStatus("系统没有可用的文件选择器");
        }
    }

    private boolean routeImport(Intent intent) {
        if (intent == null) return false;
        String action = intent.getAction();
        if (!Intent.ACTION_VIEW.equals(action) && !Intent.ACTION_SEND.equals(action)
                && !Intent.ACTION_SEND_MULTIPLE.equals(action)) return false;
        if (readerVisible) leaveReader();
        imports.submit(intent);
        return true;
    }

    @Override protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQUEST_IMPORT) {
            if (resultCode != RESULT_OK || data == null) {
                if (!imports.isCopying()) setShelfStatus("已取消选择文件");
                return;
            }
            imports.submit(data);
            return;
        }
        if (requestCode == REQUEST_IMPORT_SYNC) {
            if (resultCode != RESULT_OK || data == null || data.getData() == null) {
                setShelfStatus("已取消导入快照");
                return;
            }
            handleSyncSnapshotImportUri(data.getData());
            return;
        }
        if (requestCode == REQUEST_CREATE) {
            final File source = pendingExport;
            pendingExport = null;
            if (resultCode != RESULT_OK || data == null || data.getData() == null) {
                setShelfStatus("已取消保存，私有导出文件保留");
                return;
            }
            final Uri destination = data.getData();
            if (worker == null || source == null) return;
            worker.execute(() -> {
                try {
                    HostTask task = new HostTask(() -> destroyed);
                    long bytes = Wave3Files.copyOut(source, getContentResolver(), destination, task);
                    postUi(() -> setShelfStatus("已导出 " + bytes + " 字节"));
                    if (readerVisible) postUi(() -> setReaderStatus("导出完成 · " + bytes + " 字节"));
                } catch (Throwable error) {
                    postUi(() -> setShelfStatus("导出保存失败：" + errorText(error)));
                }
            });
        }
    }

    void importCopying(boolean copying) {
        if (destroyed) return;
        importButton.setText(copying ? "取消导入" : "导入书籍");
        importButton.setContentDescription(copying ? "取消导入" : "导入书籍");
        if (copying) setShelfStatus("正在复制所选书籍…");
    }

    void importStatus(String text) {
        if (!destroyed) setShelfStatus(text);
    }

    boolean importReady(final ReadyRequest ready) {
        if (destroyed || worker == null || store == null || pageBusy || ready == null) return false;
        if (readerVisible) return false;
        final HostTask task = beginPageTask();
        final long gen = generation;
        final String displayName = ready.title() == null || ready.title().isEmpty()
                ? "未命名" : ready.title();
        setShelfStatus("正在导入《" + displayName + "》…");
        worker.execute(() -> {
            CopyOutcome outcome = new CopyOutcome();
            try {
                task.check();
                ExReader2Core.Spec spec = specForSdkCode(ready.format().exrCode());
                if (spec == null) throw new IOException("不支持的书籍格式");
                if (ready.size() <= 0) throw new IOException("所选文件为空");
                if (ready.size() > spec.maxBytes) {
                    throw new IOException("单文件上限为 " + (spec.maxBytes >> 20) + " MiB，当前文件约 "
                            + String.format(Locale.ROOT, "%.1f", ready.size() / (1024.0 * 1024.0))
                            + " MiB，未导入");
                }
                String id = ready.id();
                int dot = id.indexOf('.');
                if (dot != 64) throw new IOException("导入暂存标识无效");
                String sha = id.substring(0, 64);
                if (!sha.matches("[0-9a-f]{64}")) throw new IOException("导入内容校验值无效");
                boolean large = ready.size() > NativeLarge.SMALL_LIMIT;
                File target = large ? ready.file()
                        : copyPrivateOriginal(ready.file(), id, sha, spec.maxBytes, task);
                task.check();
                int formatCode = ready.format().exrCode();
                String path = target.getAbsolutePath();
                NativeLibrary.ImportResult imported;
                if (large) {
                    imported = NativeLarge.importFile(store.nativeLibrary(), path, formatCode,
                            displayName, task);
                } else {
                    validateSmallFile(target, path, formatCode, task);
                    task.check();
                    imported = store.importFile(path, formatCode, displayName);
                }
                BookStore.VerifiedSource verified = store.verifySource(imported.id, sha, ready.size(), task);
                if (verified.book.format != formatCode) throw new IOException("原件格式不一致");
                task.check();
                task.commit(() -> {
                    if (!prefs.edit().putString("v2_path_" + imported.id, large ? null : path)
                            .putLong("v2_size_" + imported.id, ready.size()).commit()) {
                        throw new IOException("无法保存书籍路径记录");
                    }
                    store.finalizeImport(verified);
                    ExReader2Core.Snapshot before = core.snapshot();
                    ExReader2Core.Book existing = before.books.get(verified.key);
                    String title = existing == null || existing.title.isEmpty()
                            ? verified.book.title : existing.title;
                    String author = existing == null ? verified.book.author : existing.author;
                    long now = System.currentTimeMillis();
                    if (!core.upsertBook(verified.sha256, title, author, spec.id, verified.bytes,
                            imported.id, now)) {
                        throw new IOException("无法保存书架记录");
                    }
                    ExReader2Core.Snapshot updated = core.snapshot();
                    snapshot = updated;
                    latestSettings = updated.settings.copy();
                    outcome.snapshot = updated;
                    outcome.key = verified.key;
                    outcome.title = title;
                    outcome.created = imported.created;
                });
                if (large) NativeLarge.cache(this, formatCode, path, verified.bytes, verified.sha256, null);
                final CopyOutcome done = outcome;
                postUi(() -> {
                    if (gen == generation) finishTask(gen);
                    setShelfStatus((done.created ? "已导入《" : "已在书架中《") + done.title + "》");
                    onCoreSnapshotOnUi(done.snapshot);
                    loadShelf(shelfQuery);
                    requestNextCover();
                });
                imports.completed(this, ready, true, false);
            } catch (Throwable error) {
                postUi(() -> {
                    if (gen == generation) finishTask(gen);
                    setShelfStatus("导入未完成：" + errorText(error));
                });
                imports.completed(this, ready, true, false);
            }
        });
        return true;
    }

    private static final class CopyOutcome {
        ExReader2Core.Snapshot snapshot;
        String key = "", title = "";
        boolean created;
    }

    private ExReader2Core.Spec specForSdkCode(int code) {
        for (ExReader2Core.Spec spec : ExReader2Core.supportedFormats()) {
            if (spec.sdkCode == code) return spec;
        }
        return null;
    }

    private File privateBooksDir() throws IOException {
        File directory = new File(getFilesDir(), "v2-books");
        if (!directory.isDirectory() && !directory.mkdirs()) throw new IOException("无法创建书籍目录");
        return directory;
    }

    private void validateSmallFile(File target, String path, int formatCode, HostTask task) throws Exception {
        if (formatCode == NativeLibrary.FORMAT_PDF) {
            byte[] bytes = readPrivateFile(target, NativeLarge.SMALL_LIMIT);
            new EXReader.Pdf(bytes, fontBytes(), 0).close();
        } else if (formatCode == NativeLibrary.FORMAT_CBZ) {
            byte[] bytes = readPrivateFile(target, NativeLarge.SMALL_LIMIT);
            new EXReader.FixedDocument(EXReader.FixedFormat.CBZ, bytes).close();
        } else if (formatCode == NativeLibrary.FORMAT_PPT || formatCode == NativeLibrary.FORMAT_PPTX) {
            byte[] bytes = readPrivateFile(target, NativeLarge.SMALL_LIMIT);
            try (NativeFixed slides = new NativeFixed(formatCode, bytes, fontBytes(), task)) {
                if (slides.count() <= 0) throw new IOException("演示文稿没有可渲染的幻灯片");
            }
        } else if (formatCode != NativeLibrary.FORMAT_EPUB) {
            new EXReader.Document(path).close();
        }
    }

    private File copyPrivateOriginal(File staged, String id, String expectedSha, long maxBytes,
                                     HostTask task) throws Exception {
        File directory = privateBooksDir();
        File target = new File(directory, id);
        if (target.isFile() && target.length() > 0 && target.length() <= maxBytes) {
            if (BookStore.syncFileHash(target, task).equals(expectedSha)) return target;
        }
        File temp = new File(directory, id + ".part-" + System.nanoTime());
        MessageDigest digest = MessageDigest.getInstance("SHA-256");
        long total = 0;
        try {
            try (InputStream input = new FileInputStream(staged);
                 FileOutputStream output = new FileOutputStream(temp)) {
                byte[] buffer = new byte[65536];
                int count;
                while ((count = input.read(buffer)) > 0) {
                    task.check();
                    total += count;
                    if (total > maxBytes) throw new IOException("文件超过 32 MiB 上限");
                    output.write(buffer, 0, count);
                    digest.update(buffer, 0, count);
                }
                output.getFD().sync();
            }
            if (!hex(digest.digest()).equals(expectedSha)) throw new IOException("复制后的文件校验失败");
            if (target.exists() && !target.delete()) throw new IOException("无法替换旧的私有原件");
            if (!temp.renameTo(target)) throw new IOException("无法保存应用私有原件");
            return target;
        } finally {
            if (temp.exists()) temp.delete();
        }
    }

    private void cleanImportTemps() {
        File directory = new File(getFilesDir(), "v2-books");
        File[] files = directory.listFiles();
        if (files == null) return;
        for (File file : files) {
            if (file.isFile() && file.getName().contains(".part-")) file.delete();
        }
    }

    private static String hex(byte[] bytes) {
        StringBuilder result = new StringBuilder(bytes.length * 2);
        for (byte value : bytes) {
            result.append(Character.forDigit((value >>> 4) & 15, 16));
            result.append(Character.forDigit(value & 15, 16));
        }
        return result.toString();
    }

    private static byte[] readPrivateFile(File file, long limit) throws IOException {
        if (file.length() <= 0 || file.length() > limit) throw new IOException("书籍大小超出上限");
        try (InputStream input = new FileInputStream(file);
             ByteArrayOutputStream output = new ByteArrayOutputStream((int) file.length())) {
            byte[] buffer = new byte[65536];
            int count;
            while ((count = input.read(buffer)) > 0) output.write(buffer, 0, count);
            return output.toByteArray();
        }
    }

    // ---- Covers -------------------------------------------------------------------------------

    private void requestNextCover() {
        if (worker == null || core == null || snapshot == null) return;
        if (coverTaskRunning) {
            coverRefreshPending = true;
            return;
        }
        if (snapshot.books.isEmpty()) return;
        coverTaskRunning = true;
        coverRefreshPending = false;
        worker.execute(() -> {
            boolean posted = false;
            boolean pickedAny = false;
            String attemptedKey = null;
            try {
                ExReader2Core.Snapshot shown = snapshot;
                ExReader2Core.Book picked = null;
                for (ExReader2Core.Book book : shown.books.values()) {
                    if (coverMemory.containsKey(book.key) || coverFailed.contains(book.key)) continue;
                    picked = book;
                    break;
                }
                if (picked == null) {
                    return;
                }
                pickedAny = true;
                final String key = picked.key;
                attemptedKey = key;
                HostTask task = new HostTask(() -> destroyed);
                File cache = new File(coverDirectory(), picked.sha256 + ".png");
                final Bitmap bitmap = cache.isFile()
                        ? BitmapFactory.decodeFile(cache.getAbsolutePath())
                        : generateCover(picked, cache, task);
                if (bitmap == null) {
                    coverFailed.add(key);
                    return;
                }
                coverMemory.put(key, bitmap);
                posted = true;
                postUi(() -> {
                    coverTaskRunning = false;
                    adapter.setCover(key, bitmap);
                    if (coverRefreshPending) {
                        coverRefreshPending = false;
                        requestNextCover();
                    } else {
                        ui.postDelayed(this::requestNextCover, 25);
                    }
                });
            } catch (Throwable error) {
                if (attemptedKey != null) coverFailed.add(attemptedKey);
                Log.i(TAG, "cover skipped: " + errorText(error));
            } finally {
                if (!posted) {
                    final boolean more = pickedAny;
                    postUi(() -> {
                        coverTaskRunning = false;
                        if (coverRefreshPending) {
                            coverRefreshPending = false;
                            requestNextCover();
                        } else if (more) {
                            ui.postDelayed(this::requestNextCover, 25);
                        }
                    });
                }
            }
        });
    }

    private File coverDirectory() throws IOException {
        File directory = new File(getFilesDir(), "v2-covers");
        if (!directory.isDirectory() && !directory.mkdirs()) throw new IOException("无法创建封面目录");
        return directory;
    }

    private Bitmap generateCover(ExReader2Core.Book book, File cache, HostTask task) throws Exception {
        if (store == null) return null;
        NativeLibrary.Book sdkBook = store.find(book.sdkId);
        if (sdkBook == null) return null;
        String path = prefs.getString("v2_path_" + sdkBook.id, null);
        boolean large = book.bytes > NativeLarge.SMALL_LIMIT && sdkBook.fixed();
        if (!large && (path == null || !new File(path).isFile())) return null;
        ReadingPreferences defaults = readingPreferences(new ExReader2Core.Settings());
        Bitmap raw = null;
        boolean bounded = sdkBook.format == NativeLibrary.FORMAT_EPUB && store.bounded(sdkBook.id);
        if (sdkBook.fixed()) {
            FixedSession session = new FixedSession(large ? store.nativeLibrary() : null,
                    sdkBook.id, path, fontBytes(), sdkBook.format, task,
                    large ? NativeLarge.cacheRoot(this) : null, large ? store.verifyLarge(book, task) : null);
            try {
                PageLoad load = session.load(0, large ? 0.45f : 1.0f, task);
                if (load == null) return null;
                load.accept();
                raw = load.snapshot.bitmap;
            } finally {
                session.close();
            }
        } else {
            ReflowSession session = bounded
                    ? new ReflowSession(store, sdkBook.id, fontBytes(), defaults, PageTheme.ORIGINAL)
                    : new ReflowSession(sdkBook.id, path, fontBytes(), defaults, PageTheme.ORIGINAL);
            try {
                PageLoad load = bounded ? session.restore(0, task) : session.seek(0, task);
                if (load == null) return null;
                load.accept();
                raw = load.snapshot.bitmap;
            } finally {
                session.close();
            }
        }
        if (raw == null) return null;
        int targetW = 300, targetH = 400;
        Bitmap cover = Bitmap.createBitmap(targetW, targetH, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(cover);
        canvas.drawColor(colorBackground);
        float scale = Math.max(targetW / (float) raw.getWidth(), targetH / (float) raw.getHeight());
        float drawW = raw.getWidth() * scale, drawH = raw.getHeight() * scale;
        Rect src = new Rect(0, 0, raw.getWidth(), raw.getHeight());
        RectF dst = new RectF((targetW - drawW) / 2f, (targetH - drawH) / 2f,
                (targetW + drawW) / 2f, (targetH + drawH) / 2f);
        Paint paint = new Paint(Paint.FILTER_BITMAP_FLAG | Paint.DITHER_FLAG);
        canvas.drawBitmap(raw, src, dst, paint);
        raw.recycle();
        File temp = new File(cache.getPath() + ".tmp");
        try (FileOutputStream output = new FileOutputStream(temp)) {
            if (!cover.compress(Bitmap.CompressFormat.PNG, 92, output)) {
                temp.delete();
                cover.recycle();
                return null;
            }
            output.getFD().sync();
        }
        if (!temp.renameTo(cache)) {
            temp.delete();
        }
        return cover;
    }

    // ---- Reader lifecycle ----------------------------------------------------------------------

    private HostTask beginPageTask() {
        if (activeTask != null) activeTask.cancel();
        final long token = ++generation;
        HostTask task = new HostTask(() -> destroyed || generation != token);
        activeTask = task;
        pageBusy = true;
        if (readerView != null) {
            readerView.setSelectMode(false);
            readerView.setEnabled(false);
        }
        if (selectionBar != null) selectionBar.setVisibility(View.GONE);
        if (loading != null) loading.setVisibility(View.VISIBLE);
        if (readerEmpty != null && current == null) {
            readerEmpty.setText("正在准备页面…");
            readerEmpty.setVisibility(View.VISIBLE);
        }
        return task;
    }

    private void finishTask(long token) {
        if (token != generation) return;
        activeTask = null;
        pageBusy = false;
        if (loading != null) loading.setVisibility(View.GONE);
        if (readerView != null) readerView.setEnabled(true);
        if (imports != null) imports.pump();
        requestNextCover();
    }

    private void openBook(final ExReader2Core.Book selected) {
        if (selected == null || pageBusy || worker == null || store == null) return;
        final HostTask task = beginPageTask();
        final long token = generation;
        readerView.setPage(null);
        readerTitle.setText(selected.title);
        readerTitle.setTooltipText(selected.title);
        readerSubtitle.setText(selected.format.toUpperCase(Locale.ROOT));
        readerEmpty.setText("正在打开《" + selected.title + "》…");
        readerEmpty.setVisibility(View.VISIBLE);
        shelfPanel.setVisibility(View.GONE);
        readerPanel.setVisibility(View.VISIBLE);
        worker.execute(() -> {
            ReflowSession candidateReflow = null;
            FixedSession candidateFixed = null;
            PageLoad load = null;
            boolean accepted = false;
            try {
                task.check();
                NativeLibrary.Book target = store.find(selected.sdkId);
                if (target == null) throw new IOException("书籍不在本机 SDK 书库中");
                String path = prefs.getString("v2_path_" + target.id, null);
                boolean bounded = target.format == NativeLibrary.FORMAT_EPUB && store.bounded(target.id);
                boolean large = selected.bytes > NativeLarge.SMALL_LIMIT && target.fixed();
                if (!bounded && !large && (path == null || !new File(path).isFile())) {
                    throw new IOException("应用私有原件缺失，请重新导入");
                }
                BookStore.VerifiedSource verified = large ? store.verifyLarge(selected, task)
                        : store.verifySource(target.id, selected.sha256, selected.bytes, task);
                if (!verified.key.equals(selected.key)) throw new IOException("书籍原件身份不一致");
                if (!bounded && !large && (new File(path).length() != verified.bytes
                        || !BookStore.syncFileHash(new File(path), task).equals(verified.sha256))) {
                    throw new IOException("书籍私有原件校验失败");
                }
                ExReader2Core.Settings settings = snapshot.settings.copy();
                ReadingPreferences requestedPrefs = readingPreferences(settings);
                PageTheme pageTheme = PageTheme.sample(requestedPrefs, systemTheme(),
                        settings.originalColors);
                int[] spread = new int[0];
                ExReader2Core.Spec formatSpec = ExReader2Core.specForSdkCode(target.format);
                String format = formatSpec == null ? selected.format : formatSpec.id;
                if (target.fixed()) {
                    candidateFixed = new FixedSession(large ? store.nativeLibrary() : null,
                            target.id, path, fontBytes(), target.format, task,
                            large ? NativeLarge.cacheRoot(this) : null, verified);
                    int requested = Math.max(0, (int) Math.min(Integer.MAX_VALUE, target.position));
                    long localFixedTs = prefs.getLong("v2_fixed_ts_" + target.id, 0L);
                    if (selected.totalPages > 0 && (large || selected.readingUpdatedAt > localFixedTs)) {
                        requested = Math.max(0, selected.page);
                    }
                    if (requested >= candidateFixed.pageCount()) requested = candidateFixed.pageCount() - 1;
                    if (target.format == NativeLibrary.FORMAT_CBZ) {
                        comicWideCache.clear();
                        ComicLoad comic = buildComicLoad(candidateFixed, settings, requested,
                                target.id, task);
                        load = comic.load;
                        spread = comic.spread;
                    } else {
                        load = candidateFixed.load(requested, settings.fixedZoomPercent / 100f, task);
                    }
                } else if (bounded) {
                    candidateReflow = new ReflowSession(store, target.id, fontBytes(),
                            requestedPrefs, pageTheme.forFormat(target.format));
                    int display = Math.max(selected.page, target.position > 0
                            ? (int) Math.min(Integer.MAX_VALUE, target.position) : 0);
                    long localFlowTs = prefs.getLong("v2_flow_ts_" + target.id, 0L);
                    if (selected.isFlow && selected.flowPart >= 0
                            && selected.readingUpdatedAt > 0
                            && selected.readingUpdatedAt >= localFlowTs) {
                        try {
                            load = candidateReflow.seekFlowOffset(selected.flowPart,
                                    selected.flowOffset, display, task);
                        } catch (Exception syncedErr) {
                            Log.w(TAG, "synced flow restore failed; falling back to local progress",
                                    syncedErr);
                            load = candidateReflow.restore(display, task);
                            if (load != null && (load.snapshot.restoreNotice == null
                                    || load.snapshot.restoreNotice.isEmpty())) {
                                load.snapshot.restoreNotice = "同步的章节位置不可用，已使用本机记录打开";
                            }
                        }
                    } else {
                        load = candidateReflow.restore(display, task);
                    }
                } else {
                    candidateReflow = new ReflowSession(target.id, path, fontBytes(),
                            requestedPrefs, pageTheme.forFormat(target.format));
                    long seek = Math.max(0, target.position);
                    long[] progress = store.progress(target.id);
                    if (progress != null && progress.length >= 2 && progress[1] >= 0) seek = progress[1];
                    long localFlowTs = prefs.getLong("v2_flow_ts_" + target.id, 0L);
                    if (selected.isFlow && selected.flowPart == 0
                            && selected.flowOffset >= 0
                            && selected.readingUpdatedAt > 0
                            && selected.readingUpdatedAt >= localFlowTs) {
                        byte[] docText = candidateReflow.text();
                        long docLen = docText == null ? 0L : docText.length;
                        if (selected.flowOffset <= docLen) {
                            seek = selected.flowOffset;
                        }
                    }
                    if (seek > Integer.MAX_VALUE) throw new IOException("阅读位置超出范围");
                    load = candidateReflow.seek(seek, task);
                }
                if (load == null) throw new IOException("这本书没有可显示的页面");
                load.snapshot.sourceKey = verified.key;
                final ReflowSession nextReflow = candidateReflow;
                final FixedSession nextFixed = candidateFixed;
                final ReadingPreferences nextPrefs = requestedPrefs;
                final int[] nextSpread = spread;
                final String nextFormat = format;
                final String notice = load.snapshot.restoreNotice;
                final PageLoad ready = load;
                task.commit(() -> {
                    ready.accept();
                    closeSessionLocks();
                    reflow = nextReflow;
                    fixed = nextFixed;
                    sessionBookKey = selected.key;
                    sessionSdkBook = target;
                    sessionTitle = selected.title;
                    sessionFormat = nextFormat;
                    sessionBounded = bounded;
                    sessionSpread = nextSpread;
                    sessionPreferences = nextPrefs;
                    comicWideCache.clear();
                    if (nextSpread.length == 0) comicWideCache.clear();
                    saveProgressLocked(ready.snapshot, task);
                });
                accepted = true;
                ExReader2Core.Snapshot refreshed = core.snapshot();
                snapshot = refreshed;
                latestSettings = refreshed.settings.copy();
                final PageSnapshot shown = load.snapshot;
                final String bookKeyFinal = selected.key;
                final String titleFinal = selected.title;
                final String formatFinal = nextFormat;
                final long sdkIdFinal = target.id;
                final NativeLibrary.Book sdkBookFinal = target;
                final int[] spreadFinal = nextSpread;
                postUi(() -> {
                    if (token != generation) return;
                    finishTask(token);
                    readerVisible = true;
                    shelfPanel.setVisibility(View.GONE);
                    readerPanel.setVisibility(View.VISIBLE);
                    activeBookKey = bookKeyFinal;
                    activeBookTitle = titleFinal;
                    activeBookFormat = formatFinal;
                    activeSdkId = sdkIdFinal;
                    currentSdkBook = sdkBookFinal;
                    currentCoreBook = refreshed.books.get(bookKeyFinal);
                    currentBounded = bounded;
                    largeActive = large;
                    largeTextAllowed = nextFixed != null && nextFixed.largeText();
                    allowPageNotes = nextFixed == null || nextFixed.canAnnotate();
                    currentSpread = spreadFinal;
                    currentPreferences = nextPrefs;
                    readerView.setTurnPreferences(nextPrefs.direction, nextPrefs.input);
                    displayedSettings = refreshed.settings.copy();
                    applyTheme();
                    applyPage(shown, notice, false);
                    setReaderStatus("已打开《" + titleFinal + "》");
                });
            } catch (Throwable error) {
                final Throwable failure = error;
                postUi(() -> {
                    if (token != generation) return;
                    finishTask(token);
                    readerView.setPage(null);
                    readerPanel.setVisibility(View.GONE);
                    shelfPanel.setVisibility(View.VISIBLE);
                    readerVisible = false;
                    setShelfStatus("无法打开《" + selected.title + "》：" + errorText(failure));
                });
            } finally {
                if (load != null) load.close();
                if (!accepted) {
                    if (candidateReflow != null) candidateReflow.close();
                    if (candidateFixed != null) candidateFixed.close();
                }
            }
        });
    }

    private void applyPage(PageSnapshot page, String notice, boolean countTurn) {
        if (page == null) return;
        if (ttsSpeaking) stopSpeech();
        PageSnapshot old = current;
        current = page;
        selectionBar.setVisibility(View.GONE);
        readerView.setSelectMode(false);
        readerView.setPage(page);
        readerView.setEnabled(true);
        if (old != null && old.bitmap != null && old.bitmap != page.bitmap && !old.bitmap.isRecycled()) {
            old.bitmap.recycle();
        }
        loading.setVisibility(View.GONE);
        readerEmpty.setVisibility(View.GONE);
        updatePageChrome();
        refreshRangeMarks();
        if (notice != null && !notice.isEmpty()) setReaderStatus(notice);
        noteReadingActivity();
        if (!tickerPosted) startTicker();
        if (countTurn) {
            if (latestSettings.saveHistory) enqueueStats(0, 1);
        }
    }

    private void updatePageChrome() {
        if (current == null) return;
        readerTitle.setText(activeBookTitle);
        readerTitle.setTooltipText(activeBookTitle);
        boolean comic = "cbz".equals(activeBookFormat);
        boolean fixed = current.fixed;
        String kind = fixed ? "固定版式" : "流式排版";
        String themeSuffix = "";
        if (!fixed && (activeBookFormat.equals("txt") || activeBookFormat.equals("epub"))) {
            themeSuffix = " · " + THEME_NAMES[Math.max(0, Math.min(4, displayedSettings.theme))];
        }
        readerSubtitle.setText(activeBookFormat.toUpperCase(Locale.ROOT) + " · " + kind + themeSuffix);
        if (fixed) {
            if (currentSpread.length > 1) {
                int a = Math.min(currentSpread[0], currentSpread[1]);
                int b = Math.max(currentSpread[0], currentSpread[1]);
                pageLabel.setText("第 " + (a + 1) + "–" + (b + 1) + " / " + current.pageCount + " 页");
            } else {
                pageLabel.setText("第 " + (current.index + 1) + " / " + current.pageCount + " 页");
            }
        } else {
            pageLabel.setText("第 " + (current.index + 1) + " 页");
        }
        searchButton.setVisibility(comic || (largeActive && !largeTextAllowed) ? View.GONE : View.VISIBLE);
        actionSelect.setVisibility(comic || (largeActive && current.regionCount() == 0)
                ? View.GONE : View.VISIBLE);
        highlightSelection.setEnabled(allowPageNotes);
        noteSelection.setEnabled(allowPageNotes);
        actionComic.setVisibility(comic ? View.VISIBLE : View.GONE);
        actionZoomOut.setText(fixed ? "缩小" : "A-");
        actionZoomIn.setText(fixed ? "放大" : "A+");
        actionZoomOut.setContentDescription(fixed ? "缩小页面" : "减小字号");
        actionZoomIn.setContentDescription(fixed ? "放大页面" : "增大字号");
        actionSelect.setText(readerView.isSelectMode() ? "完成" : "选字");
        actionSpeak.setVisibility(largeActive && (!largeTextAllowed || current.text.length == 0)
                ? View.GONE : View.VISIBLE);
        actionSpeak.setText(ttsSpeaking ? "停止朗读" : "朗读");
        actionFullscreen.setText(immersive ? "退出全屏" : "全屏");
        actionBookmark.setContentDescription("添加书签");
    }

    private void refreshRangeMarks() {
        if (current == null || snapshot == null || activeBookKey.isEmpty()) {
            readerView.setRangeMarks(null);
            return;
        }
        List<ReaderView.RangeMark> marks = new ArrayList<>();
        for (ExReader2Core.Annotation annotation : snapshot.annotationsFor(activeBookKey)) {
            if (annotation.kind != ExReader2Core.KIND_HIGHLIGHT
                    && annotation.kind != ExReader2Core.KIND_NOTE) {
                continue;
            }
            if (current.bounded && annotation.isFlow && annotation.part >= 0
                    && annotation.part != current.part) {
                continue;
            }
            long start = annotation.isFlow ? annotation.effectiveFlowStart() : annotation.start;
            long end = annotation.isFlow ? annotation.effectiveFlowEnd() : annotation.end;
            if (end > start) {
                int color = ExReader2Core.COLOR_RGB[Math.max(0,
                        Math.min(ExReader2Core.COLOR_RGB.length - 1, annotation.color))];
                marks.add(new ReaderView.RangeMark(start, end, color,
                        current.fixed ? annotation.page : -1));
            }
        }
        readerView.setRangeMarks(marks);
    }

    private void leaveReader() {
        stopSpeech();
        if (immersive) applyImmersive(false);
        flushReadingTime();
        stopTicker();
        if (searchPanel != null) searchPanel.close();
        if (navigationPanel != null) navigationPanel.close();
        if (activeTask != null) activeTask.cancel();
        ++generation;
        activeTask = null;
        pageBusy = false;
        loading.setVisibility(View.GONE);
        readerView.setEnabled(true);
        readerView.setSelectMode(false);
        readerView.setPage(null);
        selectionBar.setVisibility(View.GONE);
        if (current != null && current.bitmap != null && !current.bitmap.isRecycled()) {
            current.bitmap.recycle();
        }
        current = null;
        currentSpread = new int[0];
        readerVisible = false;
        activeBookKey = "";
        activeBookTitle = "";
        activeBookFormat = "";
        activeSdkId = 0;
        currentSdkBook = null;
        currentCoreBook = null;
        currentBounded = false;
        readerPanel.setVisibility(View.GONE);
        shelfPanel.setVisibility(View.VISIBLE);
        if (worker != null) {
            worker.execute(() -> {
                closeAllSessionsLocked();
                try {
                    snapshot = core == null ? snapshot : core.snapshot();
                } catch (Throwable ignored) { }
            });
        }
        if (imports != null) imports.pump();
        loadShelf(shelfQuery);
    }

    private void closeSessionLocks() {
        closeSearchNative();
        closeDirectoryNative();
        if (reflow != null) {
            reflow.close();
            reflow = null;
        }
        if (fixed != null) {
            fixed.close();
            fixed = null;
        }
        sessionBookKey = "";
        sessionTitle = "";
        sessionFormat = "";
        sessionSdkBook = null;
        sessionBounded = false;
        sessionSpread = new int[0];
        sessionPreferences = null;
        comicWideCache.clear();
    }

    private void closeAllSessionsLocked() {
        closeSessionLocks();
    }

    private void saveProgressLocked(PageSnapshot page, HostTask task) throws Exception {
        if (page == null || sessionBookKey.isEmpty() || store == null) return;
        if (!latestSettings.saveHistory) return;
        task.check();
        long now = System.currentTimeMillis();
        if (page.fixed) {
            // Updating the SDK books row can rewrite the entire CBZ blob. Keep
            // large progress exclusively in the portable client store.
            if (fixed == null || !fixed.large()) {
                store.setPosition(page.bookId, page.index);
                prefs.edit().putLong("v2_fixed_ts_" + page.bookId, now).apply();
            }
            int total = Math.max(0, page.pageCount);
            int permille = total > 0 ? (int) Math.min(1000L, (long) (page.index + 1) * 1000L / total) : 0;
            boolean finished = total > 1 && page.index + 1 >= total;
            if (!core.updateProgress(sessionBookKey, page.index, total, permille, finished, now)) {
                throw new IOException("无法保存阅读进度");
            }
        } else if (page.bounded) {
            if (!page.preserveProgress) {
                BoundedEpub.storeProgress(store.nativeLibrary(), page);
                prefs.edit().putInt("v2_display_" + page.bookId, page.index)
                        .putLong("v2_flow_ts_" + page.bookId, now).apply();
                if (!core.updateFlowProgress(sessionBookKey, Math.max(0, page.part),
                        Math.max(0L, page.start), page.index, 0, false, now)) {
                    throw new IOException("无法保存流式阅读进度");
                }
            }
        } else {
            store.saveProgress(page.bookId, page.start);
            prefs.edit().putLong("v2_flow_ts_" + page.bookId, now).apply();
            int permille = (page.text != null && page.text.length > 0)
                    ? (int) Math.min(1000L, Math.max(0L, page.end * 1000L / page.text.length))
                    : 0;
            if (!core.updateFlowProgress(sessionBookKey, 0, Math.max(0L, page.start),
                    page.index, permille, false, now)) {
                throw new IOException("无法保存流式阅读进度");
            }
        }
    }

    private void turnPage(int delta) {
        if (!readerVisible || current == null || pageBusy || worker == null || delta == 0) return;
        final boolean isFixed = current.fixed;
        final int[] producedSpread = new int[0];
        final int[][] spreadHolder = new int[][]{producedSpread};
        runPageAction(task -> {
            if (isFixed) {
                if ("cbz".equals(sessionFormat) && fixed != null) {
                    int[] currentPages = sessionSpread.length > 0 ? sessionSpread
                            : new int[]{fixed.index()};
                    int min = currentPages[0], max = currentPages[currentPages.length - 1];
                    for (int p : currentPages) {
                        min = Math.min(min, p);
                        max = Math.max(max, p);
                    }
                    int target = delta > 0 ? max + 1 : min - 1;
                    if (target < 0 || target >= fixed.pageCount()) return null;
                    ExReader2Core.Settings settings = snapshot.settings.copy();
                    ComicLoad comic = buildComicLoad(fixed, settings, target, sessionSdkBook.id, task);
                    spreadHolder[0] = comic.spread;
                    return comic.load;
                }
                int target = fixed.index() + delta;
                if (target < 0 || target >= fixed.pageCount()) return null;
                ExReader2Core.Settings settings = snapshot.settings.copy();
                return fixed.load(target, settings.fixedZoomPercent / 100f, task);
            }
            return delta > 0 ? reflow.next(task) : reflow.previous(task);
        }, () -> {
            sessionSpread = spreadHolder[0].length > 0 ? spreadHolder[0] : new int[0];
        }, delta > 0 ? "已经是最后一页" : "已经是第一页", spreadHolder);
    }

    private interface PageProducer {
        PageLoad produce(HostTask task) throws Exception;
    }

    private interface WorkerAction {
        void run() throws Exception;
    }

    private void runPageAction(final PageProducer producer, final WorkerAction accepted,
                               final String emptyMessage, final int[][] spreadHolder) {
        runPageAction(producer, accepted, emptyMessage, spreadHolder, null);
    }

    private void runPageAction(final PageProducer producer, final WorkerAction accepted,
                               final String emptyMessage, final int[][] spreadHolder,
                               final String successStatus) {
        if (!readerVisible || current == null || pageBusy || worker == null) return;
        final HostTask task = beginPageTask();
        final long token = generation;
        final boolean countTurn = true;
        worker.execute(() -> {
            PageLoad load = null;
            try {
                task.check();
                load = producer.produce(task);
                if (load == null) {
                    postUi(() -> {
                        if (token != generation) return;
                        finishTask(token);
                        setReaderStatus(emptyMessage);
                    });
                    return;
                }
                final PageLoad ready = load;
                ready.snapshot.sourceKey = sessionBookKey;
                task.commit(() -> {
                    if (sessionBookKey.isEmpty()) throw new IOException("没有打开的书籍");
                    if (accepted != null) accepted.run();
                    saveProgressLocked(ready.snapshot, task);
                    ready.accept();
                });
                final PageSnapshot shown = load.snapshot;
                final int[] spread = spreadHolder == null ? new int[0] : spreadHolder[0];
                final ExReader2Core.Snapshot refreshed = core.snapshot();
                snapshot = refreshed;
                latestSettings = refreshed.settings.copy();
                postUi(() -> {
                    if (token != generation) return;
                    finishTask(token);
                    currentSpread = spread;
                    applyPage(shown, successStatus, countTurn);
                });
            } catch (Throwable error) {
                final Throwable failure = error;
                postUi(() -> {
                    if (token != generation) return;
                    finishTask(token);
                    setReaderStatus(errorText(failure));
                });
            } finally {
                if (load != null) load.close();
            }
        });
    }

    private static final class ComicLoad {
        PageLoad load;
        int[] spread = new int[0];
    }

    private ComicLoad buildComicLoad(FixedSession session, ExReader2Core.Settings settings,
                                     int targetPage, long bookId, HostTask task) throws Exception {
        int count = session.pageCount();
        if (count <= 0) throw new IOException("漫画没有可显示的页面");
        targetPage = Math.max(0, Math.min(count - 1, targetPage));
        if (settings.comicLayout == 1) {
            probeComicWide(session, Math.min(count - 1, targetPage + 1), task);
        }
        int[] spread;
        if (settings.comicLayout == 1) {
            boolean[] wide = new boolean[count];
            for (Map.Entry<Integer, Boolean> entry : comicWideCache.entrySet()) {
                int page = entry.getKey();
                if (page >= 0 && page < count) wide[page] = entry.getValue();
            }
            spread = ExReader2Core.comicSpread(count, settings.comicCoverAlone, targetPage, wide);
            if (spread == null || spread.length == 0) spread = new int[]{targetPage};
        } else {
            spread = new int[]{targetPage};
        }
        List<Bitmap> sources = new ArrayList<>();
        List<float[]> crops = new ArrayList<>();
        try {
            float zoom = settings.fixedZoomPercent / 100f;
            for (int page : spread) {
                PageLoad load = session.load(page, zoom, task);
                if (load == null) throw new IOException("漫画页面无法渲染");
                load.accept();
                Bitmap bitmap = load.snapshot.bitmap;
                if (bitmap == null) throw new IOException("漫画页面没有图像");
                sources.add(bitmap);
                crops.add(settings.comicAutoCrop && !settings.comicShowOriginal
                        ? detectComicCrop(bitmap, settings.comicSafetyPermille) : null);
            }
            if ((sources.size() == 2 || sources.size() == 1) && settings.comicRtl) {
                Collections.reverse(sources);
                Collections.reverse(crops);
            }
            Bitmap composed;
            if (sources.size() == 1) {
                Bitmap source = sources.get(0);
                float[] crop = crops.get(0);
                if (crop == null) {
                    composed = source;
                    sources.set(0, null);
                } else {
                    int left = Math.max(0, Math.min(source.getWidth() - 1,
                            Math.round(crop[0] * source.getWidth())));
                    int top = Math.max(0, Math.min(source.getHeight() - 1,
                            Math.round(crop[1] * source.getHeight())));
                    int right = Math.max(left + 1, Math.min(source.getWidth(),
                            Math.round(crop[2] * source.getWidth())));
                    int bottom = Math.max(top + 1, Math.min(source.getHeight(),
                            Math.round(crop[3] * source.getHeight())));
                    composed = Bitmap.createBitmap(source, left, top, right - left, bottom - top);
                }
            } else {
                int[] cropLeft = new int[sources.size()], cropTop = new int[sources.size()];
                int[] cropW = new int[sources.size()], cropH = new int[sources.size()];
                int maxH = 1, totalW = 0;
                for (int i = 0; i < sources.size(); i++) {
                    Bitmap source = sources.get(i);
                    float[] crop = crops.get(i);
                    cropLeft[i] = crop == null ? 0 : Math.max(0, Math.min(source.getWidth() - 1,
                            Math.round(crop[0] * source.getWidth())));
                    cropTop[i] = crop == null ? 0 : Math.max(0, Math.min(source.getHeight() - 1,
                            Math.round(crop[1] * source.getHeight())));
                    int right = crop == null ? source.getWidth() : Math.max(cropLeft[i] + 1,
                            Math.min(source.getWidth(), Math.round(crop[2] * source.getWidth())));
                    int bottom = crop == null ? source.getHeight() : Math.max(cropTop[i] + 1,
                            Math.min(source.getHeight(), Math.round(crop[3] * source.getHeight())));
                    cropW[i] = right - cropLeft[i];
                    cropH[i] = bottom - cropTop[i];
                    maxH = Math.max(maxH, cropH[i]);
                    totalW += cropW[i];
                }
                float scale = Math.min(1f, 2400f / Math.max(maxH, totalW));
                int outW = Math.max(1, Math.round(totalW * scale));
                int outH = Math.max(1, Math.round(maxH * scale));
                composed = Bitmap.createBitmap(outW, outH, Bitmap.Config.ARGB_8888);
                Canvas canvas = new Canvas(composed);
                canvas.drawColor(colorBackground);
                Paint paint = new Paint(Paint.FILTER_BITMAP_FLAG | Paint.DITHER_FLAG);
                float x = 0f;
                for (int i = 0; i < sources.size(); i++) {
                    Bitmap source = sources.get(i);
                    Rect src = new Rect(cropLeft[i], cropTop[i],
                            cropLeft[i] + cropW[i], cropTop[i] + cropH[i]);
                    float destW = cropW[i] * scale, destH = cropH[i] * scale;
                    RectF dst = new RectF(x, (outH - destH) / 2f, x + destW, (outH + destH) / 2f);
                    canvas.drawBitmap(source, src, dst, paint);
                    x += destW;
                }
            }
            PageSnapshot snapshotPage = new PageSnapshot(composed, true, spread[0], count, 0, 0,
                    new byte[0], 1f, composed.getWidth(), composed.getHeight(), new long[0],
                    new long[0], new float[0][], null, null, null, null, new String[0],
                    new RectF[0], 0, bookId);
            snapshotPage.layoutZoom = zoom;
            ComicLoad outcome = new ComicLoad();
            outcome.load = new PageLoad(snapshotPage, 0, () -> { }, () -> { });
            outcome.spread = spread;
            return outcome;
        } finally {
            for (Bitmap bitmap : sources) {
                if (bitmap != null && !bitmap.isRecycled()) bitmap.recycle();
            }
        }
    }

    private void probeComicWide(FixedSession session, int throughPage, HostTask task) throws Exception {
        for (int page = 0; page <= throughPage; page++) {
            if (comicWideCache.containsKey(page)) continue;
            if (session.large()) {
                comicWideCache.put(page, session.wide(page, task));
                continue;
            }
            PageLoad probe = session.load(page, 0.12f, task);
            if (probe == null) {
                comicWideCache.put(page, false);
                continue;
            }
            int width = probe.snapshot.bitmap.getWidth();
            int height = probe.snapshot.bitmap.getHeight();
            boolean wide = width > 0 && height > 0 && width > height * 1.12;
            probe.accept();
            if (!probe.snapshot.bitmap.isRecycled()) probe.snapshot.bitmap.recycle();
            comicWideCache.put(page, wide);
        }
    }

    private float[] detectComicCrop(Bitmap source, int safetyPermille) {
        if (source == null || source.getWidth() < 16 || source.getHeight() < 16) return null;
        int sampleW = Math.min(source.getWidth(), 256);
        int sampleH = Math.min(source.getHeight(), 256);
        Bitmap sample = source.getWidth() == sampleW && source.getHeight() == sampleH
                ? source : Bitmap.createScaledBitmap(source, sampleW, sampleH, true);
        try {
            int[] pixels = new int[sampleW * sampleH];
            sample.getPixels(pixels, 0, sampleW, 0, 0, sampleW, sampleH);
            return ExReader2Core.comicCrop(pixels, sampleW, sampleH, safetyPermille, true, false);
        } catch (Throwable error) {
            return null;
        } finally {
            if (sample != source) sample.recycle();
        }
    }

    // ---- Selection, zoom, theme quick controls -------------------------------------------------

    private void toggleSelectMode() {
        if (current == null || pageBusy) return;
        if ("cbz".equals(activeBookFormat)) {
            setReaderStatus("CBZ 漫画为图像阅读，不支持选字");
            return;
        }
        if ("ppt".equals(activeBookFormat) || "pptx".equals(activeBookFormat)) {
            setReaderStatus("PPT/PPTX 演示文稿为固定版式渲染，不支持选字");
            return;
        }
        if (current.fixed && current.regionCount() == 0) {
            setReaderStatus("当前页面没有可选择的文字层");
            return;
        }
        if (!current.fixed && current.glyphCount() == 0) {
            setReaderStatus("当前页面没有可选择的文字层");
            return;
        }
        readerView.setSelectMode(!readerView.isSelectMode());
        if (readerView.isSelectMode()) setReaderStatus("在页面上拖选文字，然后复制、高亮或添加笔记");
    }

    private void changeScale(int direction) {
        if (!readerVisible || current == null || pageBusy) return;
        if (current.fixed) {
            ExReader2Core.Settings next = currentSettings().copy();
            int value = Math.max(50, Math.min(300,
                    next.fixedZoomPercent + direction * 25));
            if (value == next.fixedZoomPercent) {
                setReaderStatus(value >= 300 ? "已达到最大缩放" : "已达到最小缩放");
                return;
            }
            next.fixedZoomPercent = value;
            applySettings(next);
        } else {
            ExReader2Core.Settings next = currentSettings().copy();
            int value = Math.max(12, Math.min(34, next.fontPoint + direction * 2));
            if (value == next.fontPoint) {
                setReaderStatus(value >= 34 ? "已达到最大字号" : "已达到最小字号");
                return;
            }
            next.fontPoint = value;
            applySettings(next);
        }
    }

    @Override public void onTapZone(int delta) {
        turnPage(delta);
    }

    @Override public void onSelectionChanged(Selection selection) {
        if (selection == null || selection.text == null || selection.text.isEmpty()) return;
        selectionBar.setVisibility(View.VISIBLE);
        FrameLayout.LayoutParams params = (FrameLayout.LayoutParams) selectionBar.getLayoutParams();
        int gravity = readerView.selectionInLowerHalf() ? Gravity.TOP : Gravity.BOTTOM;
        if (params.gravity != gravity) {
            params.gravity = gravity;
            selectionBar.setLayoutParams(params);
        }
        String clipped = ReaderView.clip(selection.text.replace('\n', ' '), 60);
        selectionPreview.setText("已选：" + clipped);
        noteReadingActivity();
    }

    @Override public void onSelectionCleared() {
        selectionBar.setVisibility(View.GONE);
        selectionPreview.setText("");
    }

    @Override public void onSelectModeChanged(boolean enabled) {
        if (actionSelect != null) actionSelect.setText(enabled ? "完成" : "选字");
        if (!enabled) selectionBar.setVisibility(View.GONE);
    }

    private void copySelection() {
        Selection selection = readerView.getSelection();
        if (selection == null || selection.text == null || selection.text.isEmpty()) {
            setReaderStatus("请先选择文字");
            return;
        }
        ClipboardManager clipboard = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
        if (clipboard != null) clipboard.setPrimaryClip(ClipData.newPlainText("EXReader", selection.text));
        setReaderStatus("已复制 " + selection.text.codePointCount(0, selection.text.length()) + " 个字符");
        noteReadingActivity();
    }

    private void chooseHighlightColor() {
        Selection selection = readerView.getSelection();
        if (selection == null || selection.text == null || selection.text.isEmpty() || pageBusy) {
            setReaderStatus("请先选择文字");
            return;
        }
        new AlertDialog.Builder(this).setTitle("选择高亮颜色")
                .setItems(ExReader2Core.COLOR_NAMES, (dialog, which) ->
                        saveSelectionAnnotation(ExReader2Core.KIND_HIGHLIGHT, which, ""))
                .setNegativeButton("取消", null).show();
    }

    private void showAnnotationEditor() {
        Selection selection = readerView.getSelection();
        if (selection == null || selection.text == null || selection.text.isEmpty() || pageBusy) {
            setReaderStatus("请先选择文字");
            return;
        }
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(V2Ui.dp(this, 20f), V2Ui.dp(this, 8f), V2Ui.dp(this, 20f), 0);
        final int[] color = {0};
        LinearLayout colors = new LinearLayout(this);
        colors.setOrientation(LinearLayout.HORIZONTAL);
        List<TextView> chips = new ArrayList<>();
        Runnable refresh = () -> {
            for (int i = 0; i < chips.size(); i++) {
                TextView chip = chips.get(i);
                if (i == color[0]) V2Ui.pill(chip, DIALOG_INK, DIALOG_CARD, 0);
                else V2Ui.pill(chip, ExReader2Core.COLOR_RGB[i], DIALOG_INK, DIALOG_BORDER);
            }
        };
        for (int i = 0; i < ExReader2Core.COLOR_NAMES.length; i++) {
            final int value = i;
            TextView chip = new TextView(this);
            chip.setText(ExReader2Core.COLOR_NAMES[i]);
            chip.setTextSize(12f);
            chip.setContentDescription("颜色：" + ExReader2Core.COLOR_NAMES[i]);
            LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(0,
                    V2Ui.dp(this, 36f), 1f);
            params.setMargins(V2Ui.dp(this, 2f), 0, V2Ui.dp(this, 2f), 0);
            colors.addView(chip, params);
            chip.setOnClickListener(v -> {
                color[0] = value;
                refresh.run();
            });
            chips.add(chip);
        }
        refresh.run();
        box.addView(colors);
        TextView quote = new TextView(this);
        quote.setText("“" + ReaderView.clip(selection.text.replace('\n', ' '), 120) + "”");
        quote.setTextSize(13f);
        quote.setTextColor(DIALOG_MUTED);
        quote.setPadding(0, V2Ui.dp(this, 10f), 0, V2Ui.dp(this, 6f));
        box.addView(quote);
        EditText note = new EditText(this);
        note.setHint("写下你的想法（可留空）");
        note.setContentDescription("批注笔记输入");
        note.setMinLines(3);
        note.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE);
        note.setFilters(new InputFilter[]{new InputFilter.LengthFilter(4096)});
        box.addView(note);
        new AlertDialog.Builder(this).setTitle("添加笔记")
                .setView(box)
                .setPositiveButton("保存", (dialog, which) ->
                        saveSelectionAnnotation(ExReader2Core.KIND_NOTE, color[0],
                                note.getText().toString().trim()))
                .setNegativeButton("取消", null).show();
    }

    private void saveSelectionAnnotation(final int kind, final int color, final String noteText) {
        if (!allowPageNotes) {
            setReaderStatus("此 PDF 未授权添加批注");
            return;
        }
        if (current == null || pageBusy || worker == null) return;
        final Selection selection = readerView.getSelection();
        if (selection == null || selection.text == null || selection.text.isEmpty()) {
            setReaderStatus("请先选择文字");
            return;
        }
        final PageSnapshot frame = current;
        final String bookKey = activeBookKey;
        final String quote = safeClip(selection.text, 1000);
        final String comment = noteText == null ? "" : noteText;
        final HostTask task = beginPageTask();
        final long token = generation;
        worker.execute(() -> {
            try {
                task.check();
                if (frame.bookId != (sessionSdkBook == null ? 0 : sessionSdkBook.id)
                        || !bookKey.equals(sessionBookKey)) {
                    throw new IOException("页面已切换，请重新选择文字");
                }
                final long[] sdkId = {0};
                final String sdkComment = comment.isEmpty() ? safeClip(selection.text, 80) : comment;
                String anchorPrefix = "", anchorSuffix = "", anchorChapter = "";
                if (frame.bounded && frame.sourceKey != null && !frame.sourceKey.isEmpty()) {
                    try {
                        ReadingControl control = new ReadingControl(task, null,
                                "annotation-anchor", false);
                        ReadingCapture cap = NativeReadingSdk.capture(store, frame,
                                selection.start, selection.end, fontBytes(), fontSize(),
                                null, task, control);
                        if (cap != null) {
                            String p = cap.text(1), s = cap.text(2);
                            if (p != null) anchorPrefix = p;
                            if (s != null) anchorSuffix = s;
                            if (cap.chapter != null) anchorChapter = cap.chapter;
                        }
                    } catch (Throwable ignored) {
                        // Fall back to exact SDK byteStart/byteEnd when context capture is unavailable.
                    }
                }
                final String fPrefix = anchorPrefix, fSuffix = anchorSuffix, fChapter = anchorChapter;
                final boolean isFlow = !frame.fixed;
                final int part = frame.fixed ? -1 : (frame.bounded ? Math.max(0, frame.part) : 0);
                final long byteStart = isFlow ? selection.start : 0L;
                final long byteEnd = isFlow ? selection.end : 0L;
                final long charStart = isFlow ? 0L : selection.start;
                final long charEnd = isFlow ? 0L : selection.end;
                task.commit(() -> {
                    if (frame.fixed) {
                        sdkId[0] = store.saveFixedNote(frame.bookId, 0, frame.index,
                                selection.start, selection.end, sdkComment);
                    } else if (frame.bounded) {
                        reflow.saveBoundedNote(0, selection.start, selection.end, sdkComment);
                        long best = 0;
                        String partStr = Integer.toString(frame.part);
                        for (NativeLibrary.Note candidate : store.notes(frame.bookId)) {
                            boolean samePart = candidate.location == null
                                    || candidate.location.length == 0
                                    || partStr.equals(candidate.location[0]);
                            if (samePart && candidate.start == selection.start
                                    && candidate.end == selection.end) {
                                best = Math.max(best, candidate.id);
                            }
                        }
                        sdkId[0] = best;
                    } else {
                        sdkId[0] = store.saveNote(frame.bookId, 0, selection.start, selection.end,
                                sdkComment);
                    }
                    core.addAnnotationEx(bookKey, kind, color, frame.index, frame.index,
                            selection.start, selection.end, isFlow, false, part,
                            byteStart, byteEnd, charStart, charEnd, "", fChapter,
                            fPrefix, fSuffix, quote, comment, sdkId[0],
                            System.currentTimeMillis());
                });
                ExReader2Core.Snapshot updated = core.snapshot();
                snapshot = updated;
                latestSettings = updated.settings.copy();
                postUi(() -> {
                    if (token != generation) return;
                    finishTask(token);
                    displayedSettings = updated.settings.copy();
                    refreshRangeMarks();
                    readerView.setSelectMode(false);
                    setReaderStatus(kind == ExReader2Core.KIND_NOTE ? "笔记已保存" : "高亮已保存");
                    noteReadingActivity();
                });
            } catch (Throwable error) {
                postUi(() -> {
                    if (token != generation) return;
                    finishTask(token);
                    setReaderStatus("保存失败：" + errorText(error));
                });
            }
        });
    }

    private void addBookmark() {
        if (current == null || pageBusy || worker == null) return;
        final PageSnapshot frame = current;
        final String bookKey = activeBookKey;
        final HostTask task = beginPageTask();
        final long token = generation;
        worker.execute(() -> {
            try {
                task.check();
                if (frame.bookId != (sessionSdkBook == null ? 0 : sessionSdkBook.id)
                        || !bookKey.equals(sessionBookKey)) {
                    throw new IOException("页面已切换");
                }
                task.commit(() -> {
                    long sdkId = 0;
                    boolean isFlow = !frame.fixed;
                    int part = frame.fixed ? -1 : (frame.bounded ? Math.max(0, frame.part) : 0);
                    String chapterLabel = "";
                    if (!frame.fixed && frame.bounded && frame.boundedLocation != null
                            && frame.boundedLocation.length >= 8
                            && frame.boundedLocation[7] != null) {
                        chapterLabel = frame.boundedLocation[7];
                    }
                    if (!frame.fixed && frame.bounded && reflow != null) {
                        long start = frame.start;
                        long end = Math.max(frame.start + 1, frame.end);
                        reflow.saveBoundedNote(0, start, end, "书签");
                        String partStr = Integer.toString(frame.part);
                        for (NativeLibrary.Note note : store.notes(frame.bookId)) {
                            boolean samePart = note.location == null || note.location.length == 0
                                    || partStr.equals(note.location[0]);
                            if (samePart && note.start == start && note.end == end) {
                                sdkId = Math.max(sdkId, note.id);
                            }
                        }
                    }
                    long off = frame.fixed ? 0L : Math.max(0L, frame.start);
                    core.addAnnotationEx(bookKey, ExReader2Core.KIND_BOOKMARK, 0, frame.index,
                            frame.index, off, off, isFlow, false, part,
                            isFlow ? off : 0L, isFlow ? off : 0L, 0L, 0L,
                            "", chapterLabel, "", "", "", chapterLabel, sdkId,
                            System.currentTimeMillis());
                });
                ExReader2Core.Snapshot updated = core.snapshot();
                snapshot = updated;
                latestSettings = updated.settings.copy();
                postUi(() -> {
                    if (token != generation) return;
                    finishTask(token);
                    setReaderStatus("已添加书签 · 第 " + (frame.index + 1) + " 页");
                    noteReadingActivity();
                });
            } catch (Throwable error) {
                postUi(() -> {
                    if (token != generation) return;
                    finishTask(token);
                    setReaderStatus("添加书签失败：" + errorText(error));
                });
            }
        });
    }

    private void addPageNote() {
        if (current == null || pageBusy) return;
        if (!allowPageNotes) {
            setReaderStatus("此 PDF 未授权添加批注");
            return;
        }
        EditText input = new EditText(this);
        input.setHint("写下这一页的想法");
        input.setContentDescription("页面笔记输入");
        input.setMinLines(3);
        input.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE);
        input.setFilters(new InputFilter[]{new InputFilter.LengthFilter(4096)});
        final PageSnapshot frame = current;
        final String bookKey = activeBookKey;
        new AlertDialog.Builder(this).setTitle("页面笔记 · 第 " + (frame.index + 1) + " 页")
                .setView(input)
                .setPositiveButton("保存", (dialog, which) -> {
                    String note = input.getText().toString().trim();
                    if (note.isEmpty()) {
                        setReaderStatus("页面笔记不能为空");
                        return;
                    }
                    if (worker == null) return;
                    final HostTask task = beginPageTask();
                    final long token = generation;
                    worker.execute(() -> {
                        try {
                            task.check();
                            task.commit(() -> {
                                boolean isFlow = !frame.fixed;
                                int part = frame.fixed ? -1 : (frame.bounded ? Math.max(0, frame.part) : 0);
                                long off = frame.fixed ? 0L : Math.max(0L, frame.start);
                                String chapterLabel = (frame.bounded && frame.boundedLocation != null
                                        && frame.boundedLocation.length >= 8
                                        && frame.boundedLocation[7] != null)
                                        ? frame.boundedLocation[7] : "";
                                core.addAnnotationEx(bookKey,
                                        ExReader2Core.KIND_PAGE_NOTE, 0, frame.index, frame.index,
                                        off, off, isFlow, false, part,
                                        isFlow ? off : 0L, isFlow ? off : 0L, 0L, 0L,
                                        "", chapterLabel, "", "", "", note, 0,
                                        System.currentTimeMillis());
                            });
                            ExReader2Core.Snapshot updated = core.snapshot();
                            snapshot = updated;
                            postUi(() -> {
                                if (token != generation) return;
                                finishTask(token);
                                setReaderStatus("页面笔记已保存");
                            });
                        } catch (Throwable error) {
                            postUi(() -> {
                                if (token != generation) return;
                                finishTask(token);
                                setReaderStatus("保存失败：" + errorText(error));
                            });
                        }
                    });
                }).setNegativeButton("取消", null).show();
    }

    private void showAnnotations() {
        if (current == null || snapshot == null) return;
        final String bookKey = activeBookKey;
        final String title = activeBookTitle;
        final List<ExReader2Core.Annotation> items = snapshot.annotationsFor(bookKey);
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        int pad = V2Ui.dp(this, 16f);
        box.setPadding(pad, V2Ui.dp(this, 4f), pad, V2Ui.dp(this, 4f));
        TextView summary = new TextView(this);
        summary.setText(items.isEmpty() ? "本书还没有书签或批注" : "共 " + items.size() + " 条 · 点按跳转，长按删除");
        summary.setTextColor(DIALOG_MUTED);
        summary.setTextSize(12f);
        box.addView(summary);
        ListView list = new ListView(this);
        final List<String> rows = new ArrayList<>();
        for (ExReader2Core.Annotation item : items) rows.add(annotationRow(item));
        ArrayAdapter<String> rowAdapter = new ArrayAdapter<>(this,
                android.R.layout.simple_list_item_1, rows);
        list.setAdapter(rowAdapter);
        box.addView(list, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT,
                items.isEmpty() ? V2Ui.dp(this, 24f) : V2Ui.dp(this, 260f)));
        LinearLayout exports = new LinearLayout(this);
        exports.setOrientation(LinearLayout.HORIZONTAL);
        Button exportMd = new Button(this);
        exportMd.setText("导出 Markdown");
        exportMd.setAllCaps(false);
        Button exportJson = new Button(this);
        exportJson.setText("导出 JSON");
        exportJson.setAllCaps(false);
        exports.addView(exportMd, new LinearLayout.LayoutParams(0,
                LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        exports.addView(exportJson, new LinearLayout.LayoutParams(0,
                LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        box.addView(exports);
        styleDialogButton(exportMd);
        styleDialogButton(exportJson);
        AlertDialog dialog = new AlertDialog.Builder(this)
                .setTitle("书签与批注")
                .setView(box)
                .setNegativeButton("关闭", null)
                .create();
        exportMd.setOnClickListener(v -> {
            dialog.dismiss();
            exportAnnotations(bookKey, title, "md");
        });
        exportJson.setOnClickListener(v -> {
            dialog.dismiss();
            exportAnnotations(bookKey, title, "json");
        });
        list.setOnItemClickListener((parent, view, position, id) -> {
            if (position < 0 || position >= items.size()) return;
            final ExReader2Core.Annotation target = items.get(position);
            dialog.dismiss();
            jumpToAnnotation(target);
        });
        list.setOnItemLongClickListener((parent, view, position, id) -> {
            if (position < 0 || position >= items.size()) return true;
            final ExReader2Core.Annotation target = items.get(position);
            AlertDialog.Builder confirm = new AlertDialog.Builder(this).setTitle("删除这条记录？")
                    .setMessage(annotationRow(target))
                    .setPositiveButton("删除", (d, w) -> {
                        dialog.dismiss();
                        deleteAnnotation(target);
                    })
                    .setNegativeButton("取消", null);
            if (!target.quote.isEmpty()) {
                confirm.setNeutralButton("脱敏摘录", (d, w) -> {
                    if (worker == null || core == null) return;
                    worker.execute(() -> {
                        try {
                            core.setAnnotationRedacted(target.id, true);
                            ExReader2Core.Snapshot updated = core.snapshot();
                            snapshot = updated;
                            postUi(() -> setReaderStatus("已脱敏该条批注摘录（同步不上传原文）"));
                        } catch (Throwable error) {
                            postUi(() -> setReaderStatus("脱敏失败：" + errorText(error)));
                        }
                    });
                });
            }
            confirm.show();
            return true;
        });
        dialog.show();
    }

    private String annotationRow(ExReader2Core.Annotation item) {
        StringBuilder row = new StringBuilder();
        row.append("[").append(item.kindLabel()).append("] ");
        if (item.isFlow && item.part >= 0) {
            if (!item.chapter.isEmpty()) {
                row.append(ReaderView.clip(item.chapter, 24));
            } else {
                row.append("第 ").append(item.part + 1).append(" 章");
            }
            if (item.page > 0) row.append(" · 第 ").append(item.page + 1).append(" 页");
        } else {
            row.append("第 ").append(item.page + 1).append(" 页");
        }
        if (item.kind == ExReader2Core.KIND_HIGHLIGHT || item.kind == ExReader2Core.KIND_NOTE) {
            row.append(" · ").append(ExReader2Core.COLOR_NAMES[Math.max(0,
                    Math.min(ExReader2Core.COLOR_NAMES.length - 1, item.color))]);
        }
        if (item.quoteRedacted) {
            row.append(" · （摘录已脱敏）");
        } else if (!item.quote.isEmpty()) {
            row.append("\n“").append(ReaderView.clip(item.quote.replace('\n', ' '), 72)).append("”");
        }
        if (!item.note.isEmpty() && !(item.kind == ExReader2Core.KIND_BOOKMARK
                && item.note.equals(item.chapter))) {
            row.append("\n").append(ReaderView.clip(item.note.replace('\n', ' '), 96));
        }
        return row.toString();
    }

    private void deleteAnnotation(final ExReader2Core.Annotation target) {
        if (worker == null) return;
        final NativeLibrary.Book sdk = currentSdkBook;
        final long sdkId = activeSdkId;
        final HostTask task = new HostTask(() -> destroyed);
        worker.execute(() -> {
            try {
                if (target.sdkNoteId > 0) {
                    NativeLibrary.Book resolved = sdk != null ? sdk : store.find(sdkId);
                    if (resolved != null) {
                        if (resolved.fixed()) store.removeFixedNote(resolved.id, target.sdkNoteId);
                        else store.removeNote(resolved.id, target.sdkNoteId);
                    }
                }
                if (!core.removeAnnotation(target.id)) throw new IOException("记录已不存在");
                ExReader2Core.Snapshot updated = core.snapshot();
                snapshot = updated;
                postUi(() -> {
                    refreshRangeMarks();
                    setReaderStatus("已删除标注");
                });
            } catch (Throwable error) {
                postUi(() -> setReaderStatus("删除失败：" + errorText(error)));
            }
        });
    }

    private void jumpToAnnotation(final ExReader2Core.Annotation item) {
        if (!readerVisible || current == null || pageBusy || worker == null) return;
        final NativeLibrary.Book sdk = currentSdkBook;
        if (sdk == null) return;
        final boolean isFixed = sdk.fixed();
        final int[][] spreadHolder = {new int[0]};
        runPageAction(task -> {
            PageLoad load;
            if (isFixed) {
                if (sdk.format == NativeLibrary.FORMAT_CBZ && fixed != null) {
                    ExReader2Core.Settings settings = snapshot.settings.copy();
                    ComicLoad comic = buildComicLoad(fixed, settings, item.page, sdk.id, task);
                    spreadHolder[0] = comic.spread;
                    load = comic.load;
                } else {
                    ExReader2Core.Settings settings = snapshot.settings.copy();
                    load = fixed.load(item.page, settings.fixedZoomPercent / 100f, task);
                }
                if (load != null && (item.kind == ExReader2Core.KIND_HIGHLIGHT
                        || item.kind == ExReader2Core.KIND_NOTE)) {
                    load.snapshot.highlightStart = item.start;
                    load.snapshot.highlightEnd = item.end;
                }
            } else if (currentBounded) {
                NativeLibrary.Note found = null;
                if (item.sdkNoteId > 0) {
                    for (NativeLibrary.Note note : store.notes(sdk.id)) {
                        if (note.id == item.sdkNoteId) { found = note; break; }
                    }
                }
                if (found != null) {
                    load = reflow.seek(found, task);
                    if (load != null && (item.kind == ExReader2Core.KIND_HIGHLIGHT
                            || item.kind == ExReader2Core.KIND_NOTE)) {
                        load.snapshot.highlightStart = found.start;
                        load.snapshot.highlightEnd = found.end;
                    }
                } else if (item.isFlow && item.part >= 0) {
                    boolean wantHighlight = item.kind == ExReader2Core.KIND_HIGHLIGHT
                            || item.kind == ExReader2Core.KIND_NOTE;
                    load = reflow.seekFlowLocation(item.part, item.effectiveFlowStart(),
                            item.effectiveFlowEnd(), item.quoteRedacted ? null : item.quote,
                            item.prefix, item.suffix, item.chapter, wantHighlight, 0, task);
                } else {
                    for (NativeLibrary.Note note : store.notes(sdk.id)) {
                        if (note.start == item.start && note.end == item.end) {
                            found = note;
                            break;
                        }
                    }
                    if (found == null) throw new IOException("该位置在当前 EPUB 章节中不可用");
                    load = reflow.seek(found, task);
                    if (load != null && (item.kind == ExReader2Core.KIND_HIGHLIGHT
                            || item.kind == ExReader2Core.KIND_NOTE)) {
                        load.snapshot.highlightStart = found.start;
                        load.snapshot.highlightEnd = found.end;
                    }
                }
            } else {
                long targetStart = item.isFlow ? item.effectiveFlowStart() : item.start;
                long targetEnd = item.isFlow ? item.effectiveFlowEnd() : item.end;
                load = reflow.seek(targetStart, task);
                if (load != null && (item.kind == ExReader2Core.KIND_HIGHLIGHT
                        || item.kind == ExReader2Core.KIND_NOTE)) {
                    load.snapshot.highlightStart = targetStart;
                    load.snapshot.highlightEnd = targetEnd;
                }
            }
            if (load == null) throw new IOException("记录位置不可用");
            return load;
        }, () -> sessionSpread = spreadHolder[0], "记录位置不可用", spreadHolder,
                "已跳转到记录位置");
    }

    // ---- Reading timer & statistics ------------------------------------------------------------

    private boolean readingEligible() {
        return resumed && readerVisible && !destroyed && !activeBookKey.isEmpty()
                && latestSettings.saveHistory && hasWindowFocus();
    }

    private void noteReadingActivity() {
        lastActivityMono = SystemClock.elapsedRealtime();
    }

    private void startTicker() {
        if (tickerPosted || !readerVisible || destroyed) return;
        tickerPosted = true;
        long now = SystemClock.elapsedRealtime();
        lastTickMono = now;
        lastActivityMono = now;
        pendingMs = 0;
        ui.removeCallbacks(readingTicker);
        ui.postDelayed(readingTicker, 5000);
    }

    private void stopTicker() {
        ui.removeCallbacks(readingTicker);
        tickerPosted = false;
        pendingMs = 0;
    }

    private void flushReadingTime() {
        if (!tickerPosted) return;
        ui.removeCallbacks(readingTicker);
        tickerPosted = false;
        if (readingEligible()) {
            long nowMono = SystemClock.elapsedRealtime();
            long delta = nowMono - lastTickMono;
            if (delta > 0 && delta <= MAX_TICK_DELTA_MS
                    && nowMono - lastActivityMono <= IDLE_LIMIT_MS) {
                pendingMs += delta;
            }
            if (pendingMs >= 1000) {
                long seconds = pendingMs / 1000;
                pendingMs -= seconds * 1000;
                enqueueStats(seconds, 0);
            }
        }
        pendingMs = 0;
    }

    private void enqueueStats(final long seconds, final int pageTurns) {
        if (worker == null || core == null || !latestSettings.saveHistory) return;
        final String key = activeBookKey, title = activeBookTitle, format = activeBookFormat;
        if (key.isEmpty() || (seconds <= 0 && pageTurns <= 0)) return;
        final PageSnapshot page = current;
        final int pageIndex = page == null ? 0 : page.index;
        final int totalPages = page != null && page.fixed ? page.pageCount : 0;
        worker.execute(() -> {
            try {
                long now = System.currentTimeMillis();
                core.statsAdd(key, title, format, totalPages, pageIndex, seconds, pageTurns,
                        now, tzOffsetMinutes(now));
            } catch (Throwable error) {
                Log.w(TAG, "stats update failed: " + errorText(error));
            }
        });
    }

    private static int tzOffsetMinutes(long epochMs) {
        return TimeZone.getDefault().getOffset(epochMs) / 60000;
    }

    private static String formatDuration(long seconds) {
        if (seconds < 60) return seconds + " 秒";
        long minutes = seconds / 60;
        if (minutes < 60) return minutes + " 分钟";
        long hours = minutes / 60, rem = minutes % 60;
        return rem == 0 ? hours + " 小时" : hours + " 小时 " + rem + " 分钟";
    }

    private void openStats() {
        if (worker == null || core == null) return;
        worker.execute(() -> {
            try {
                long now = System.currentTimeMillis();
                ExReader2Core.StatsReport report = core.statsReport(now, tzOffsetMinutes(now));
                postUi(() -> showStatsDialog(report));
            } catch (Throwable error) {
                postUi(() -> setGlobalStatus("无法读取阅读统计：" + errorText(error)));
            }
        });
    }

    private TextView statRow(LinearLayout parent, String label, String value) {
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setGravity(Gravity.CENTER_VERTICAL);
        TextView name = new TextView(this);
        name.setText(label);
        name.setTextSize(14f);
        name.setTextColor(DIALOG_MUTED);
        row.addView(name, new LinearLayout.LayoutParams(0,
                LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        TextView amount = new TextView(this);
        amount.setText(value);
        amount.setTextSize(15f);
        amount.setTextColor(DIALOG_INK);
        amount.setTypeface(android.graphics.Typeface.DEFAULT_BOLD);
        row.addView(amount);
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        params.setMargins(0, V2Ui.dp(this, 4f), 0, V2Ui.dp(this, 4f));
        parent.addView(row, params);
        return amount;
    }

    private void showStatsDialog(final ExReader2Core.StatsReport report) {
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        int pad = V2Ui.dp(this, 18f);
        box.setPadding(pad, V2Ui.dp(this, 4f), pad, V2Ui.dp(this, 4f));
        statRow(box, "今日阅读", formatDuration(report.todaySeconds));
        statRow(box, "连续阅读", report.currentStreak + " 天（最长 " + report.longestStreak + " 天）");
        statRow(box, "累计阅读", formatDuration(report.totalSeconds));
        statRow(box, "最近 7 天", formatDuration(report.weekSeconds));
        statRow(box, "累计翻页", report.totalPageTurns + " 次");
        statRow(box, "达标天数", report.goalDays + " 天（连续 " + report.goalStreak + " 天）");

        TextView chartTitle = new TextView(this);
        chartTitle.setText("最近 7 天阅读时长");
        chartTitle.setTextSize(13f);
        chartTitle.setTextColor(DIALOG_MUTED);
        chartTitle.setPadding(0, V2Ui.dp(this, 10f), 0, V2Ui.dp(this, 4f));
        box.addView(chartTitle);
        V2BarChartView chart = new V2BarChartView(this);
        int startIndex = Math.max(0, report.days.length() - 7);
        int count = report.days.length() - startIndex;
        long[] seconds = new long[Math.max(0, count)];
        String[] labels = new String[Math.max(0, count)];
        for (int i = 0; i < count; i++) {
            JSONObject day = report.days.optJSONObject(startIndex + i);
            if (day == null) day = new JSONObject();
            seconds[i] = day.optLong("seconds");
            String date = day.optString("date");
            labels[i] = date.length() >= 10 ? date.substring(8) : "";
        }
        chart.setData(seconds, labels, DIALOG_ACCENT, V2Ui.alpha(DIALOG_INK, 22), DIALOG_MUTED);
        box.addView(chart, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, V2Ui.dp(this, 120f)));

        TextView goalLabel = new TextView(this);
        goalLabel.setText("每日目标：" + report.goalMinutes + " 分钟");
        goalLabel.setTextSize(13f);
        goalLabel.setTextColor(DIALOG_INK);
        goalLabel.setPadding(0, V2Ui.dp(this, 8f), 0, 0);
        box.addView(goalLabel);
        SeekBar goal = new SeekBar(this);
        goal.setMax(595);
        goal.setProgress(Math.max(0, Math.min(595, report.goalMinutes - 5)));
        goal.setContentDescription("每日阅读目标分钟数");
        box.addView(goal, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, V2Ui.dp(this, 34f)));
        final int[] goalDraft = {report.goalMinutes};
        goal.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar seekBar, int progress, boolean fromUser) {
                int value = 5 + progress;
                goalDraft[0] = value;
                int rounded = Math.max(5, Math.min(600, 5 + Math.round((value - 5) / 5f) * 5));
                goalLabel.setText("每日目标：" + rounded + " 分钟");
            }
            @Override public void onStartTrackingTouch(SeekBar seekBar) { }
            @Override public void onStopTrackingTouch(SeekBar seekBar) {
                int rounded = Math.max(5, Math.min(600, 5 + Math.round((goalDraft[0] - 5) / 5f) * 5));
                goalDraft[0] = rounded;
                goalLabel.setText("每日目标：" + rounded + " 分钟");
                setDailyGoal(rounded);
            }
        });

        if (report.books.length() > 0) {
            TextView booksTitle = new TextView(this);
            booksTitle.setText("书籍阅读");
            booksTitle.setTextSize(13f);
                booksTitle.setTextColor(DIALOG_MUTED);
            booksTitle.setPadding(0, V2Ui.dp(this, 10f), 0, V2Ui.dp(this, 4f));
            box.addView(booksTitle);
            for (int i = 0; i < report.books.length(); i++) {
                JSONObject book = report.books.optJSONObject(i);
                if (book == null) continue;
                TextView row = new TextView(this);
                row.setTextSize(13f);
                row.setTextColor(DIALOG_INK);
                String progress = book.optInt("progressPermille") > 0
                        ? " · " + Math.round(book.optInt("progressPermille") / 10f) + "%" : "";
                row.setText("· " + book.optString("title") + " — "
                        + formatDuration(book.optLong("seconds")) + " · "
                        + book.optInt("pageTurns") + " 次翻页" + progress);
                row.setPadding(0, V2Ui.dp(this, 3f), 0, V2Ui.dp(this, 3f));
                box.addView(row);
            }
        }

        LinearLayout actions = new LinearLayout(this);
        actions.setOrientation(LinearLayout.HORIZONTAL);
        Button markdown = new Button(this);
        markdown.setText("导出 Markdown");
        markdown.setAllCaps(false);
        Button json = new Button(this);
        json.setText("导出 JSON");
        json.setAllCaps(false);
        actions.addView(markdown, new LinearLayout.LayoutParams(0,
                LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        actions.addView(json, new LinearLayout.LayoutParams(0,
                LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        box.addView(actions);
        styleDialogButton(markdown);
        styleDialogButton(json);
        Button clear = new Button(this);
        clear.setText("清空阅读统计");
        clear.setAllCaps(false);
        styleDialogButton(clear);
        box.addView(clear, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));

        ScrollView scroll = new ScrollView(this);
        scroll.addView(box);
        final AlertDialog dialog = new AlertDialog.Builder(this)
                .setTitle("阅读统计")
                .setView(scroll)
                .setNegativeButton("关闭", null)
                .create();
        markdown.setOnClickListener(v -> {
            dialog.dismiss();
            exportStats("md");
        });
        json.setOnClickListener(v -> {
            dialog.dismiss();
            exportStats("json");
        });
        clear.setOnClickListener(v -> new AlertDialog.Builder(this)
                .setTitle("清空阅读统计？")
                .setMessage("将清空本机全部阅读时长与翻页统计；书库、批注与原始文件不受影响。")
                .setPositiveButton("清空", (d, w) -> {
                    dialog.dismiss();
                    clearStats();
                })
                .setNegativeButton("取消", null).show());
        dialog.show();
    }

    private void setDailyGoal(final int minutes) {
        if (worker == null || core == null) return;
        worker.execute(() -> {
            try {
                if (!core.statsSetGoal(minutes)) throw new IOException("无法保存每日目标");
                ExReader2Core.Snapshot updated = core.snapshot();
                latestSettings = updated.settings.copy();
                postUi(() -> {
                    onCoreSnapshotOnUi(updated);
                    setShelfStatus("每日目标已更新为 " + minutes + " 分钟");
                });
            } catch (Throwable error) {
                postUi(() -> setShelfStatus("每日目标未保存：" + errorText(error)));
            }
        });
    }

    private void clearStats() {
        if (worker == null || core == null) return;
        worker.execute(() -> {
            try {
                if (!core.statsClear()) throw new IOException("无法清空统计");
                postUi(() -> setShelfStatus("阅读统计已清空"));
            } catch (Throwable error) {
                postUi(() -> setShelfStatus("清空统计失败：" + errorText(error)));
            }
        });
    }

    // ---- Exports ------------------------------------------------------------------------------

    private void setGlobalStatus(String text) {
        setShelfStatus(text);
        if (readerVisible) setReaderStatus(text);
    }

    private File writeExportFile(String content, String name) throws Exception {
        File directory = new File(getFilesDir().getCanonicalFile(), "client2/exports");
        if (!directory.isDirectory() && !directory.mkdirs()) throw new IOException("无法创建导出目录");
        File target = new File(directory, name);
        File temp = new File(directory, name + ".tmp");
        try (FileOutputStream output = new FileOutputStream(temp)) {
            output.write(content.getBytes(StandardCharsets.UTF_8));
            output.getFD().sync();
        }
        if (target.exists() && !target.delete()) {
            temp.delete();
            throw new IOException("无法替换旧的导出文件");
        }
        if (!temp.renameTo(target)) {
            temp.delete();
            throw new IOException("无法写入导出文件");
        }
        return target;
    }

    private static String safeStem(String value) {
        StringBuilder out = new StringBuilder();
        for (int i = 0; i < value.length(); i++) {
            char c = value.charAt(i);
            if (Character.isLetterOrDigit(c) || c == '-' || c == '_') out.append(c);
            else if (c == ' ') out.append('-');
            if (out.length() >= 48) break;
        }
        return out.length() == 0 ? "exreader" : out.toString();
    }

    private void exportAnnotations(final String bookKey, final String title, final String format) {
        if (worker == null || core == null) return;
        worker.execute(() -> {
            try {
                String content = core.exportAnnotations(bookKey, title, format);
                String extension = "json".equals(format) ? "json" : "md";
                File file = writeExportFile(content, "annotations." + extension);
                postUi(() -> launchSaveDocument(file,
                        safeStem(title) + "-annotations." + extension,
                        "json".equals(extension) ? "application/json" : "text/markdown"));
            } catch (Throwable error) {
                Log.w(TAG, "annotation export failed", error);
                postUi(() -> setGlobalStatus("导出标注失败：" + errorText(error)));
            }
        });
    }

    private void exportStats(final String format) {
        if (worker == null || core == null) return;
        worker.execute(() -> {
            try {
                long now = System.currentTimeMillis();
                String content = core.statsExport(format, now, tzOffsetMinutes(now));
                String extension = "json".equals(format) ? "json" : "md";
                File file = writeExportFile(content, "stats." + extension);
                postUi(() -> launchSaveDocument(file, "exreader2-stats." + extension,
                        "json".equals(extension) ? "application/json" : "text/markdown"));
            } catch (Throwable error) {
                Log.w(TAG, "stats export failed", error);
                postUi(() -> setGlobalStatus("导出统计失败：" + errorText(error)));
            }
        });
    }

    private void launchSaveDocument(File source, String name, String mime) {
        pendingExport = source;
        Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .setType(mime)
                .putExtra(Intent.EXTRA_TITLE, name);
        try {
            startActivityForResult(intent, REQUEST_CREATE);
        } catch (ActivityNotFoundException error) {
            pendingExport = null;
            Log.w(TAG, "no document provider for " + mime, error);
            setGlobalStatus("系统没有可用的文件保存位置，私有导出文件保留");
        } catch (RuntimeException error) {
            pendingExport = null;
            Log.w(TAG, "document creation failed for " + mime, error);
            setGlobalStatus("无法打开系统保存位置：" + errorText(error));
        }
    }

    private static String mimeForFormat(String format) {
        switch (format) {
            case "pdf": return "application/pdf";
            case "epub": return "application/epub+zip";
            case "cbz": return "application/vnd.comicbook+zip";
            case "txt": return "text/plain";
            case "html": return "text/html";
            case "fb2": return "application/x-fictionbook+xml";
            case "docx": return "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
            case "rtf": return "application/rtf";
            case "mobi": return "application/x-mobipocket-ebook";
            case "ppt": return "application/vnd.ms-powerpoint";
            case "pptx": return "application/vnd.openxmlformats-officedocument.presentationml.presentation";
            default: return "application/octet-stream";
        }
    }

    private void exportOriginal(final ExReader2Core.Book book) {
        if (worker == null || store == null || book == null) return;
        if (!BuildConfig.READER_WAVE3) {
            setGlobalStatus("当前构建未包含原件导出模块");
            return;
        }
        setGlobalStatus("正在准备《" + book.title + "》的原件…");
        worker.execute(() -> {
            try {
                // Android's app-files alias contains a symlink component on some images
                // (e.g. /data/user/0 <-> /data/data). The original-export module walks
                // every component with O_NOFOLLOW, so hand it the canonical app-owned path.
                File files = getFilesDir().getCanonicalFile();
                File directory = new File(files, "client2/original-export");
                if (!directory.isDirectory() && !directory.mkdirs()) throw new IOException("无法创建原件导出目录");
                directory = directory.getCanonicalFile();
                if (!directory.getPath().startsWith(files.getPath() + File.separator)) {
                    throw new IOException("原件导出目录不在应用私有目录");
                }
                HostTask task = new HostTask(() -> destroyed);
                File saved = null;
                String reason = "";
                if (book.bytes > NativeLarge.SMALL_LIMIT) {
                    NativeLibrary.Book row = store.find(book.sdkId);
                    if (row == null) throw new IOException("原件不存在");
                    try (NativeLarge original = new NativeLarge(store.nativeLibrary(), book.sdkId,
                            row.format, fontBytes(), task, NativeLarge.cacheRoot(this),
                            store.verifyLarge(book, task))) {
                        if (!original.canCopy) throw new IOException("此 PDF 未授权复制原件");
                    }
                    saved = exportVerifiedSdkOriginal(book, directory, task);
                } else if ("ppt".equals(book.format) || "pptx".equals(book.format)) {
                    // apps/reader/original-export currently allowlists SDK formats 1..9;
                    // export verified PPT/PPTX originals directly from the SDK source.
                    saved = exportVerifiedSdkOriginal(book, directory, task);
                } else {
                    NativeOriginalExport.Result result = NativeOriginalExport.export(
                            store.nativeLibrary().checked(), new long[]{book.sdkId},
                            directory.getAbsolutePath(), task);
                    for (NativeOriginalExport.Item item : result.items) {
                        if (item.saved()) saved = new File(item.path);
                        else if (!item.reason().isEmpty()) reason = item.reason();
                    }
                }
                if (saved == null || !saved.isFile()) {
                    throw new IOException("未形成原件" + (reason.isEmpty() ? "" : "：" + reason));
                }
                final File source = saved;
                Log.i(TAG, "original export ready format=" + book.format + " bytes=" + source.length());
                postUi(() -> {
                    setGlobalStatus("原件已准备，可选择位置另存");
                    launchSaveDocument(source, safeStem(book.title) + "." + book.format,
                            mimeForFormat(book.format));
                });
            } catch (Throwable error) {
                Log.w(TAG, "original export failed", error);
                postUi(() -> setGlobalStatus("导出原件失败：" + errorText(error)));
            }
        });
    }

    private File exportVerifiedSdkOriginal(ExReader2Core.Book book, File directory, HostTask task)
            throws Exception {
        if (book.sha256 == null || !book.sha256.matches("[0-9a-f]{64}")) {
            throw new IOException("原件校验值无效");
        }
        File target = new File(directory, book.sha256 + "." + book.format);
        if (target.isFile() && target.length() == book.bytes
                && BookStore.syncFileHash(target, task).equals(book.sha256)) {
            return target;
        }
        File temp = new File(directory, book.sha256 + "." + book.format + ".tmp");
        try {
            java.security.MessageDigest digest = java.security.MessageDigest.getInstance("SHA-256");
            long copied = 0;
            try (NativeLibrary.Source source = store.nativeLibrary().source(book.sdkId);
                 FileOutputStream out = new FileOutputStream(temp)) {
                long limit = "pdf".equals(book.format) || "cbz".equals(book.format)
                        ? 128L << 20 : NativeLarge.SMALL_LIMIT;
                if (source.size <= 0 || source.size > limit) {
                    throw new IOException("原件大小超出格式上限");
                }
                if (book.bytes > 0 && source.size != book.bytes) {
                    throw new IOException("原件长度与记录不一致");
                }
                byte[] buffer = new byte[source.size > NativeLarge.SMALL_LIMIT ? 4 << 20 : 65536];
                while (copied < source.size) {
                    task.check();
                    int want = (int) Math.min(buffer.length, source.size - copied);
                    int got = source.read(copied, buffer, want);
                    if (got <= 0 || got > want) throw new IOException("读取 SDK 原件失败");
                    digest.update(buffer, 0, got);
                    out.write(buffer, 0, got);
                    copied += got;
                }
                out.getFD().sync();
            }
            StringBuilder hex = new StringBuilder(64);
            for (byte value : digest.digest()) hex.append(String.format(Locale.ROOT, "%02x", value & 255));
            if (!book.sha256.equals(hex.toString())) {
                throw new IOException("导出原件哈希校验失败");
            }
            if (target.exists() && !target.delete()) throw new IOException("无法替换已有原件缓存");
            if (!temp.renameTo(target)) throw new IOException("无法发布导出原件");
            return target;
        } finally {
            if (temp.exists() && !temp.delete()) temp.deleteOnExit();
        }
    }

    // ---- Reader and shelf menus ---------------------------------------------------------------

    private void showReaderMoreMenu() {
        if (current == null || pageBusy) return;
        List<String> items = new ArrayList<>();
        items.add("页面笔记");
        items.add("书签与批注");
        items.add("编辑书籍信息");
        if (BuildConfig.READER_WAVE3) items.add("导出原件");
        items.add("关于 EXReader 2.0");
        new AlertDialog.Builder(this).setTitle("阅读更多操作")
                .setItems(items.toArray(new String[0]), (dialog, which) -> {
                    String item = items.get(which);
                    if (item.equals("页面笔记")) addPageNote();
                    else if (item.equals("书签与批注")) showAnnotations();
                    else if (item.equals("编辑书籍信息")) {
                        ExReader2Core.Book book = snapshot == null ? null
                                : snapshot.books.get(activeBookKey);
                        if (book != null) showBookInfoDialog(book);
                    } else if (item.equals("导出原件")) {
                        ExReader2Core.Book book = snapshot == null ? null
                                : snapshot.books.get(activeBookKey);
                        if (book != null) exportOriginal(book);
                        else setReaderStatus("当前书籍记录不可用");
                    } else showAbout();
                }).setNegativeButton("关闭", null).show();
    }

    private void showBookMenu(final ExReader2Core.Book book) {
        if (book == null) return;
        String[] items = {"阅读", book.favorite ? "取消收藏" : "收藏", "编辑信息",
                "导出原件", "从书架移除"};
        new AlertDialog.Builder(this).setTitle(book.title)
                .setItems(items, (dialog, which) -> {
                    if (which == 0) openBook(book);
                    else if (which == 1) toggleFavorite(book);
                    else if (which == 2) showBookInfoDialog(book);
                    else if (which == 3) exportOriginal(book);
                    else confirmRemoveBook(book);
                }).setNegativeButton("取消", null).show();
    }

    private void toggleFavorite(final ExReader2Core.Book book) {
        if (worker == null || core == null) return;
        worker.execute(() -> {
            try {
                if (!core.setFavorite(book.key, !book.favorite)) throw new IOException("无法更新收藏");
                ExReader2Core.Snapshot updated = core.snapshot();
                snapshot = updated;
                postUi(() -> {
                    onCoreSnapshotOnUi(updated);
                    loadShelf(shelfQuery);
                    setShelfStatus((book.favorite ? "已取消收藏：" : "已收藏：") + book.title);
                });
            } catch (Throwable error) {
                postUi(() -> setShelfStatus("收藏操作失败：" + errorText(error)));
            }
        });
    }

    private void showBookInfoDialog(final ExReader2Core.Book book) {
        ScrollView scroll = new ScrollView(this);
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        int pad = V2Ui.dp(this, 20f);
        box.setPadding(pad, V2Ui.dp(this, 8f), pad, 0);
        scroll.addView(box);
        TextView labels = new TextView(this);
        labels.setText("书名");
        labels.setTextSize(12f);
        labels.setTextColor(DIALOG_MUTED);
        box.addView(labels);
        final EditText title = new EditText(this);
        title.setText(book.title);
        title.setSingleLine(true);
        title.setFilters(new InputFilter[]{new InputFilter.LengthFilter(256)});
        box.addView(title);
        TextView authorLabel = new TextView(this);
        authorLabel.setText("作者");
        authorLabel.setTextSize(12f);
        authorLabel.setTextColor(DIALOG_MUTED);
        authorLabel.setPadding(0, V2Ui.dp(this, 8f), 0, 0);
        box.addView(authorLabel);
        final EditText author = new EditText(this);
        author.setText(book.author == null ? "" : book.author);
        author.setSingleLine(true);
        author.setFilters(new InputFilter[]{new InputFilter.LengthFilter(128)});
        box.addView(author);
        TextView seriesLabel = new TextView(this);
        seriesLabel.setText("系列 / 卷号（可选）");
        seriesLabel.setTextSize(12f);
        seriesLabel.setTextColor(DIALOG_MUTED);
        seriesLabel.setPadding(0, V2Ui.dp(this, 8f), 0, 0);
        box.addView(seriesLabel);
        LinearLayout seriesRow = new LinearLayout(this);
        seriesRow.setOrientation(LinearLayout.HORIZONTAL);
        final EditText series = new EditText(this);
        series.setHint("系列名称");
        series.setText(book.series == null ? "" : book.series);
        series.setSingleLine(true);
        series.setFilters(new InputFilter[]{new InputFilter.LengthFilter(128)});
        final EditText seriesIndex = new EditText(this);
        seriesIndex.setHint("卷号");
        seriesIndex.setInputType(InputType.TYPE_CLASS_NUMBER);
        seriesIndex.setSingleLine(true);
        seriesIndex.setFilters(new InputFilter[]{new InputFilter.LengthFilter(4)});
        if (book.seriesIndex > 0) seriesIndex.setText(Integer.toString(book.seriesIndex));
        seriesRow.addView(series, new LinearLayout.LayoutParams(0,
                LinearLayout.LayoutParams.WRAP_CONTENT, 3f));
        seriesRow.addView(seriesIndex, new LinearLayout.LayoutParams(0,
                LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        box.addView(seriesRow);
        TextView tagsLabel = new TextView(this);
        tagsLabel.setText("标签（用逗号或顿号分隔，可选）");
        tagsLabel.setTextSize(12f);
        tagsLabel.setTextColor(DIALOG_MUTED);
        tagsLabel.setPadding(0, V2Ui.dp(this, 8f), 0, 0);
        box.addView(tagsLabel);
        final EditText tagsInput = new EditText(this);
        tagsInput.setHint("例如：科幻、收藏");
        tagsInput.setText(book.tagsCsv());
        tagsInput.setSingleLine(true);
        tagsInput.setFilters(new InputFilter[]{new InputFilter.LengthFilter(256)});
        box.addView(tagsInput);
        TextView info = new TextView(this);
        String bytes = book.bytes >= 1048576
                ? String.format(Locale.ROOT, "%.1f MiB", book.bytes / 1048576.0)
                : String.format(Locale.ROOT, "%.1f KiB", book.bytes / 1024.0);
        info.setText(book.format.toUpperCase(Locale.ROOT) + " · " + bytes
                + "\nSHA-256 " + book.sha256.substring(0, 16) + "…");
        info.setTextSize(11f);
        info.setTextColor(DIALOG_MUTED);
        info.setPadding(0, V2Ui.dp(this, 12f), 0, 0);
        box.addView(info);
        new AlertDialog.Builder(this).setTitle("书籍信息")
                .setView(scroll)
                .setPositiveButton("保存", (dialog, which) -> {
                    final String newTitle = title.getText().toString().trim();
                    final String newAuthor = author.getText().toString().trim();
                    final String newSeries = series.getText().toString().trim();
                    int parsedIndex = 0;
                    String idxText = seriesIndex.getText().toString().trim();
                    if (!idxText.isEmpty()) {
                        try { parsedIndex = Math.max(0, Math.min(9999, Integer.parseInt(idxText))); }
                        catch (NumberFormatException ignored) { parsedIndex = 0; }
                    }
                    final int newSeriesIndex = parsedIndex;
                    String rawTags = tagsInput.getText().toString().trim();
                    List<String> tagList = new ArrayList<>();
                    if (!rawTags.isEmpty()) {
                        for (String part : rawTags.split("[,，、;；]")) {
                            String trimmed = part.trim();
                            if (!trimmed.isEmpty()) tagList.add(trimmed);
                        }
                    }
                    final String[] newTags = tagList.toArray(new String[0]);
                    if (newTitle.isEmpty()) {
                        setGlobalStatus("书名不能为空");
                        return;
                    }
                    if (worker == null || core == null) return;
                    worker.execute(() -> {
                        try {
                            if (!core.updateBookDetails(book.key, newTitle, newAuthor, newSeries,
                                    newSeriesIndex, newTags, true, System.currentTimeMillis()))
                                throw new IOException("书籍已不在书架");
                            ExReader2Core.Snapshot updated = core.snapshot();
                            snapshot = updated;
                            final ExReader2Core.Book fresh = updated.books.get(book.key);
                            postUi(() -> {
                                onCoreSnapshotOnUi(updated);
                                if (readerVisible && book.key.equals(activeBookKey) && fresh != null) {
                                    activeBookTitle = fresh.title;
                                    currentCoreBook = fresh;
                                    readerTitle.setText(fresh.title);
                                    readerTitle.setTooltipText(fresh.title);
                                }
                                if (!readerVisible) loadShelf(shelfQuery);
                                setGlobalStatus("书籍信息已更新");
                            });
                        } catch (Throwable error) {
                            postUi(() -> setGlobalStatus("保存失败：" + errorText(error)));
                        }
                    });
                })
                .setNegativeButton("取消", null).show();
    }

    private void confirmRemoveBook(final ExReader2Core.Book book) {
        new AlertDialog.Builder(this).setTitle("从书架移除？")
                .setMessage("将移除《" + book.title + "》的书架记录和本书书签/批注记录；导入原件仍保留在应用私有目录。")
                .setPositiveButton("移除", (dialog, which) -> {
                    if (worker == null || core == null) return;
                    worker.execute(() -> {
                        try {
                            if (!core.removeBook(book.key)) throw new IOException("书籍已不在书架");
                            if (book.bytes > NativeLarge.SMALL_LIMIT) {
                                store.forgetSource(book.sdkId);
                                int format = "pdf".equals(book.format)
                                        ? NativeLibrary.FORMAT_PDF : NativeLibrary.FORMAT_CBZ;
                                NativeLarge.cache(ExReader2Activity.this, format, null,
                                        book.bytes, book.sha256, null);
                            }
                            ExReader2Core.Snapshot updated = core.snapshot();
                            snapshot = updated;
                            postUi(() -> {
                                coverFailed.add(book.key);
                                onCoreSnapshotOnUi(updated);
                                loadShelf(shelfQuery);
                                setShelfStatus("已从书架移除《" + book.title + "》");
                            });
                        } catch (Throwable error) {
                            postUi(() -> setShelfStatus("移除失败：" + errorText(error)));
                        }
                    });
                }).setNegativeButton("取消", null).show();
    }

    // ---- Comic layout dialog ------------------------------------------------------------------

    private void showComicDialog() {
        if (current == null || pageBusy || !"cbz".equals(activeBookFormat)) return;
        final ExReader2Core.Settings draft = currentSettings().copy();
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        int pad = V2Ui.dp(this, 18f);
        box.setPadding(pad, V2Ui.dp(this, 4f), pad, V2Ui.dp(this, 4f));
        TextView modeLabel = new TextView(this);
        modeLabel.setText("阅读版式");
        modeLabel.setTextSize(13f);
        modeLabel.setTextColor(DIALOG_MUTED);
        box.addView(modeLabel);
        LinearLayout modeRow = new LinearLayout(this);
        box.addView(modeRow);
        TextView single = new TextView(this);
        single.setText("单页");
        single.setContentDescription("漫画单页");
        TextView dual = new TextView(this);
        dual.setText("双页跨页");
        dual.setContentDescription("漫画双页");
        modeRow.addView(single, weighted(38));
        modeRow.addView(dual, weighted(38));
        LinearLayout.LayoutParams singleParams = (LinearLayout.LayoutParams) single.getLayoutParams();
        singleParams.setMargins(0, 0, V2Ui.dp(this, 8f), 0);
        Runnable refresh = () -> {
            if (draft.comicLayout == 0) {
                V2Ui.pill(single, DIALOG_INK, DIALOG_CARD, 0);
                V2Ui.pill(dual, V2Ui.alpha(DIALOG_INK, 18), DIALOG_INK, 0);
            } else {
                V2Ui.pill(single, V2Ui.alpha(DIALOG_INK, 18), DIALOG_INK, 0);
                V2Ui.pill(dual, DIALOG_INK, DIALOG_CARD, 0);
            }
        };
        single.setOnClickListener(v -> {
            draft.comicLayout = 0;
            refresh.run();
        });
        dual.setOnClickListener(v -> {
            draft.comicLayout = 1;
            refresh.run();
        });
        refresh.run();

        TextView dirLabel = new TextView(this);
        dirLabel.setText("翻页方向");
        dirLabel.setTextSize(13f);
        dirLabel.setTextColor(DIALOG_MUTED);
        dirLabel.setPadding(0, V2Ui.dp(this, 10f), 0, 0);
        box.addView(dirLabel);
        LinearLayout dirRow = new LinearLayout(this);
        box.addView(dirRow);
        TextView ltr = new TextView(this);
        ltr.setText("左 → 右");
        ltr.setContentDescription("漫画从左向右");
        TextView rtl = new TextView(this);
        rtl.setText("右 → 左（日漫）");
        rtl.setContentDescription("漫画从右向左");
        dirRow.addView(ltr, weighted(38));
        dirRow.addView(rtl, weighted(38));
        ((LinearLayout.LayoutParams) ltr.getLayoutParams()).setMargins(0, 0, V2Ui.dp(this, 8f), 0);
        Runnable refreshDir = () -> {
            if (!draft.comicRtl) {
                V2Ui.pill(ltr, DIALOG_INK, DIALOG_CARD, 0);
                V2Ui.pill(rtl, V2Ui.alpha(DIALOG_INK, 18), DIALOG_INK, 0);
            } else {
                V2Ui.pill(ltr, V2Ui.alpha(DIALOG_INK, 18), DIALOG_INK, 0);
                V2Ui.pill(rtl, DIALOG_INK, DIALOG_CARD, 0);
            }
        };
        ltr.setOnClickListener(v -> {
            draft.comicRtl = false;
            refreshDir.run();
        });
        rtl.setOnClickListener(v -> {
            draft.comicRtl = true;
            refreshDir.run();
        });
        refreshDir.run();

        android.widget.CheckBox coverAlone = new android.widget.CheckBox(this);
        coverAlone.setText("首页单独显示");
        coverAlone.setTextColor(DIALOG_INK);
        coverAlone.setChecked(draft.comicCoverAlone);
        coverAlone.setOnCheckedChangeListener((b, checked) -> draft.comicCoverAlone = checked);
        box.addView(coverAlone);
        android.widget.CheckBox autoCrop = new android.widget.CheckBox(this);
        autoCrop.setText("保守自动裁边");
        autoCrop.setTextColor(DIALOG_INK);
        autoCrop.setChecked(draft.comicAutoCrop);
        autoCrop.setOnCheckedChangeListener((b, checked) -> draft.comicAutoCrop = checked);
        box.addView(autoCrop);
        android.widget.CheckBox original = new android.widget.CheckBox(this);
        original.setText("查看未裁边原图");
        original.setTextColor(DIALOG_INK);
        original.setChecked(draft.comicShowOriginal);
        original.setOnCheckedChangeListener((b, checked) -> draft.comicShowOriginal = checked);
        box.addView(original);
        TextView safetyLabel = new TextView(this);
        safetyLabel.setText(String.format(Locale.ROOT, "裁边安全边距：%.1f%%",
                draft.comicSafetyPermille / 10f));
        safetyLabel.setTextSize(13f);
        safetyLabel.setTextColor(DIALOG_INK);
        box.addView(safetyLabel);
        SeekBar safety = new SeekBar(this);
        safety.setMax(80);
        safety.setProgress(draft.comicSafetyPermille);
        safety.setContentDescription("裁边安全边距");
        safety.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar seekBar, int progress, boolean fromUser) {
                draft.comicSafetyPermille = progress;
                safetyLabel.setText(String.format(Locale.ROOT, "裁边安全边距：%.1f%%", progress / 10f));
            }
            @Override public void onStartTrackingTouch(SeekBar seekBar) { }
            @Override public void onStopTrackingTouch(SeekBar seekBar) { }
        });
        box.addView(safety, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, V2Ui.dp(this, 34f)));
        TextView hint = new TextView(this);
        hint.setText("自动裁边仅识别浅色纸边或深色黑边；满版画面、空白页和混杂边缘会保留原样。");
        hint.setTextSize(11f);
        hint.setTextColor(DIALOG_MUTED);
        box.addView(hint);
        new AlertDialog.Builder(this).setTitle("漫画版式与裁边")
                .setView(box)
                .setPositiveButton("应用", (dialog, which) -> applySettings(draft.copy()))
                .setNegativeButton("取消", null).show();
    }

    private LinearLayout.LayoutParams weighted(int heightDp) {
        return new LinearLayout.LayoutParams(0, V2Ui.dp(this, heightDp), 1f);
    }

    // ---- Search & directory --------------------------------------------------------------------

    private void showLargePagePicker() {
        int count = current.pageCount;
        long book = activeSdkId;
        EditText input = new EditText(this);
        input.setInputType(InputType.TYPE_CLASS_NUMBER);
        input.setContentDescription("大文件页码");
        input.setHint("1 – " + count);
        new AlertDialog.Builder(this).setTitle("跳转到指定页")
                .setView(input).setNegativeButton("取消", null)
                .setPositiveButton("跳转", (dialog, which) -> {
                    if (pageBusy || current == null || activeSdkId != book) return;
                    int number;
                    try { number = Integer.parseInt(input.getText().toString()); }
                    catch (NumberFormatException invalid) { number = 0; }
                    if (number < 1 || number > count) {
                        setReaderStatus("请输入 1 至 " + count + " 的页码");
                        return;
                    }
                    final int page = number - 1;
                    final int[][] spread = {new int[0]};
                    runPageAction(task -> {
                        ExReader2Core.Settings settings = snapshot.settings.copy();
                        if ("cbz".equals(sessionFormat)) {
                            ComicLoad comic = buildComicLoad(fixed, settings, page, book, task);
                            spread[0] = comic.spread;
                            return comic.load;
                        }
                        return fixed.load(page, settings.fixedZoomPercent / 100f, task);
                    }, () -> sessionSpread = spread[0], "无法跳转到指定页", spread);
                }).show();
    }

    private void openDirectory() {
        if (current == null || pageBusy) return;
        if (largeActive) {
            showLargePagePicker();
            return;
        }
        if (!BuildConfig.READER_NAVIGATION) {
            setReaderStatus("当前构建未包含目录模块");
            return;
        }
        navigationPanel.show(activeSdkId);
    }

    @Override public void scan(final long book, final String query, final boolean next,
                               final HostTask task, final Consumer<NativeSearch.Batch> done,
                               final Consumer<Throwable> failed) {
        final ExecutorService owner = worker;
        if (owner == null || destroyed) {
            failed.accept(new HostTask.Cancelled());
            return;
        }
        final float size = fontSize();
        owner.execute(() -> {
            try {
                task.check();
                if (store == null) throw new HostTask.Cancelled();
                NativeSearch.validate(query);
                if (fixed != null && fixed.large()) {
                    if (sessionSdkBook == null || sessionSdkBook.id != book || !fixed.largeText())
                        throw new HostTask.Cancelled();
                    if (!next) {
                        closeSearchNative();
                        largeSearch = fixed.startSearch(query);
                    }
                    if (largeSearch == null || !largeSearch.query.equals(query))
                        throw new IOException("请重新搜索这本书");
                    NativeSearch.Batch batch = largeSearch.next(task);
                    if (batch.complete) closeSearchNative();
                    task.check();
                    done.accept(batch);
                    return;
                }
                NativeSearch.Control control = new NativeSearch.Control(task, getFilesDir(), false);
                if (!next) {
                    closeSearchNative();
                    search = new NativeSearch(store, book, query, fontBytes(), size, task, control);
                } else if (search == null || search.bookId != book) {
                    throw new IllegalStateException("请重新搜索这本书");
                }
                NativeSearch.Batch batch = search.next(control);
                if (batch.complete) closeSearchNative();
                task.check();
                done.accept(batch);
            } catch (Throwable error) {
                closeSearchNative();
                failed.accept(error);
            }
        });
    }

    @Override public void resolve(final long book, final NativeSearch.Hit hit, final HostTask task,
                                  final Consumer<NativeSearch.Match> done,
                                  final Consumer<Throwable> failed) {
        final ExecutorService owner = worker;
        if (owner == null || destroyed) {
            failed.accept(new HostTask.Cancelled());
            return;
        }
        final float size = fontSize();
        owner.execute(() -> {
            try {
                task.check();
                if (store == null) throw new HostTask.Cancelled();
                if (sessionSdkBook == null || sessionSdkBook.id != book) throw new HostTask.Cancelled();
                NativeSearch.Match match = fixed != null && fixed.large()
                        ? fixed.resolve(hit, task)
                        : NativeSearch.resolve(store, book, hit, fontBytes(), size, task);
                task.check();
                done.accept(match);
            } catch (Throwable error) {
                failed.accept(error);
            }
        });
    }

    @Override public void navigate(final long book, final NativeSearch.Hit hit,
                                   final NativeSearch.Match match) {
        if (match.state != NativeSearch.FOUND || !readerVisible || current == null || pageBusy
                || activeSdkId != book) return;
        if (match.unit < 0 || match.unit > Integer.MAX_VALUE || match.start < 0
                || match.end < match.start) {
            setReaderStatus("搜索位置不可用");
            return;
        }
        final boolean isFixed = current.fixed;
        final int[][] spreadHolder = {new int[0]};
        runPageAction(task -> {
            PageLoad load;
            if (isFixed) {
                if (fixed == null) throw new IOException("固定版式会话不可用");
                ExReader2Core.Settings settings = snapshot.settings.copy();
                if ("cbz".equals(activeBookFormat)) {
                    ComicLoad comic = buildComicLoad(fixed, settings, (int) match.unit, book, task);
                    spreadHolder[0] = comic.spread;
                    load = comic.load;
                } else {
                    load = fixed.load((int) match.unit, settings.fixedZoomPercent / 100f, task);
                }
            } else {
                if (reflow == null) throw new IOException("流式排版会话不可用");
                load = reflow.seekSearch(hit, match, task);
            }
            if (load != null) {
                load.snapshot.highlightStart = match.start;
                load.snapshot.highlightEnd = match.end;
            }
            return load;
        }, () -> sessionSpread = spreadHolder[0], "搜索位置不可用", spreadHolder,
                "已跳转到搜索结果");
    }

    @Override public void releaseSearch() {
        ExecutorService owner = worker;
        if (owner != null && !owner.isShutdown()) owner.execute(this::closeSearchNative);
    }

    private void closeSearchNative() {
        largeSearch = null;
        if (search != null) {
            try { search.close(); } catch (Throwable ignored) { }
            search = null;
        }
    }

    @Override public void directory(final long book, final HostTask task,
                                    final Consumer<NativeNavigation.Info> done,
                                    final Consumer<Throwable> failed) {
        final ExecutorService owner = worker;
        if (owner == null || destroyed) {
            failed.accept(new HostTask.Cancelled());
            return;
        }
        owner.execute(() -> {
            try {
                task.check();
                closeDirectoryNative();
                navigation = new NativeNavigation(store, book, fontBytes(), task,
                        new NativeNavigation.Control(task, getFilesDir(), false));
                NativeNavigation.Info info = navigation.info();
                task.check();
                done.accept(info);
            } catch (Throwable error) {
                closeDirectoryNative();
                failed.accept(error);
            }
        });
    }

    @Override public void directoryPage(final long book, final long parent, final long first,
                                        final HostTask task,
                                        final Consumer<NativeNavigation.Page> done,
                                        final Consumer<Throwable> failed) {
        final ExecutorService owner = worker;
        if (owner == null || destroyed) {
            failed.accept(new HostTask.Cancelled());
            return;
        }
        owner.execute(() -> {
            try {
                task.check();
                if (navigation == null || navigation.book != book) throw new HostTask.Cancelled();
                NativeNavigation.Page page = navigation.page(parent, first);
                task.check();
                done.accept(page);
            } catch (Throwable error) {
                failed.accept(error);
            }
        });
    }

    @Override public void directoryResolve(final long book, final long row, final long part,
                                           final String cfi, final HostTask task,
                                           final Consumer<NativeNavigation.Destination> done,
                                           final Consumer<Throwable> failed) {
        final ExecutorService owner = worker;
        if (owner == null || destroyed) {
            failed.accept(new HostTask.Cancelled());
            return;
        }
        final float size = fontSize();
        owner.execute(() -> {
            try {
                task.check();
                if (navigation == null || navigation.book != book) throw new HostTask.Cancelled();
                NativeNavigation.Destination destination = navigation.resolve(store, row, part, cfi,
                        fontBytes(), size, task,
                        new NativeNavigation.Control(task, getFilesDir(), false));
                task.check();
                done.accept(destination);
            } catch (Throwable error) {
                failed.accept(error);
            }
        });
    }

    @Override public void navigateDirectory(final NativeNavigation.Destination destination) {
        NativeNavigation.Result target = destination.result;
        if ((target.status != NativeNavigation.OK && target.status != NativeNavigation.PART_ONLY)
                || current == null || pageBusy || activeSdkId != destination.book
                || target.part < 0 || target.part > Integer.MAX_VALUE || target.offset < 0
                || ("cbz".equals(activeBookFormat) && target.part > Integer.MAX_VALUE)) {
            setReaderStatus("目录目标不可用");
            return;
        }
        final boolean isFixed = current.fixed;
        final int[][] spreadHolder = {new int[0]};
        runPageAction(task -> {
            BookStore.VerifiedSource source = store.verifySource(destination.book, null, 0, task);
            if (!(source.key + "@exreader-sdk-" + NativeNavigation.nativeParser()).equals(destination.key)) {
                throw new IOException("目录原件已改变");
            }
            if (isFixed) {
                if (fixed == null) throw new IOException("固定版式会话不可用");
                ExReader2Core.Settings settings = snapshot.settings.copy();
                if ("cbz".equals(activeBookFormat)) {
                    ComicLoad comic = buildComicLoad(fixed, settings, (int) target.part,
                            destination.book, task);
                    spreadHolder[0] = comic.spread;
                    return comic.load;
                }
                return fixed.load((int) target.part, settings.fixedZoomPercent / 100f, task);
            }
            return reflow.seekNavigation(destination, task);
        }, () -> sessionSpread = spreadHolder[0], "目录目标不可用", spreadHolder,
                "已跳转到目录目标");
    }

    @Override public void releaseDirectory() {
        ExecutorService owner = worker;
        if (owner != null && !owner.isShutdown()) owner.execute(this::closeDirectoryNative);
    }

    private void closeDirectoryNative() {
        if (navigation != null) {
            try { navigation.close(); } catch (Throwable ignored) { }
            navigation = null;
        }
    }

    // ---- Opt-in Cross-Device Sync v2 (Windows Desktop 2.0 compatible) -------------------------

    private void openCrossDeviceSync() {
        if (core == null || syncExecutor == null || v2SyncDialog == null) {
            setShelfStatus("书库尚未就绪，请稍后再试");
            return;
        }
        syncExecutor.execute(() -> {
            ExReader2Core.SyncStatus status = null;
            try {
                status = core.syncStatus();
            } catch (Throwable error) {
                Log.w(TAG, "sync status unavailable", error);
            }
            final ExReader2Core.SyncStatus resolved = status;
            postUi(() -> v2SyncDialog.show(resolved, syncBusy));
        });
    }

    private void executeSyncWork(String label, Runnable task) {
        if (syncExecutor == null || syncBusy) return;
        syncBusy = true;
        if (v2SyncDialog != null && v2SyncDialog.isShowing()) {
            syncExecutor.execute(() -> {
                ExReader2Core.SyncStatus before = null;
                try {
                    if (core != null) before = core.syncStatus();
                } catch (Throwable ignored) { }
                final ExReader2Core.SyncStatus shown = before;
                postUi(() -> {
                    if (v2SyncDialog != null) v2SyncDialog.render(shown, true);
                });
                Throwable failure = null;
                try {
                    task.run();
                } catch (Throwable error) {
                    failure = error;
                } finally {
                    syncBusy = false;
                }
                ExReader2Core.SyncStatus after = null;
                ExReader2Core.Snapshot refreshed = null;
                try {
                    if (core != null) {
                        after = core.syncStatus();
                        refreshed = core.snapshot();
                        snapshot = refreshed;
                    }
                } catch (Throwable ignored) { }
                final ExReader2Core.SyncStatus finalStatus = after;
                final ExReader2Core.Snapshot finalSnap = refreshed;
                final Throwable finalFailure = failure;
                postUi(() -> {
                    if (finalSnap != null) {
                        onCoreSnapshotOnUi(finalSnap);
                        if (!readerVisible) loadShelf(shelfQuery);
                    }
                    if (v2SyncDialog != null) v2SyncDialog.render(finalStatus, false);
                    if (finalFailure != null) {
                        setShelfStatus("同步失败：" + errorText(finalFailure));
                    } else if (finalStatus != null && !finalStatus.lastError.isEmpty()) {
                        setShelfStatus(finalStatus.lastError);
                    } else if (finalStatus != null && !finalStatus.lastSummary.isEmpty()) {
                        setShelfStatus(finalStatus.lastSummary);
                    }
                });
            });
            return;
        }
        syncExecutor.execute(() -> {
            Throwable failure = null;
            try {
                task.run();
            } catch (Throwable error) {
                failure = error;
            } finally {
                syncBusy = false;
            }
            ExReader2Core.SyncStatus after = null;
            ExReader2Core.Snapshot refreshed = null;
            try {
                if (core != null) {
                    after = core.syncStatus();
                    refreshed = core.snapshot();
                    snapshot = refreshed;
                }
            } catch (Throwable ignored) { }
            final ExReader2Core.SyncStatus finalStatus = after;
            final ExReader2Core.Snapshot finalSnap = refreshed;
            final Throwable finalFailure = failure;
            postUi(() -> {
                if (finalSnap != null) {
                    onCoreSnapshotOnUi(finalSnap);
                    if (!readerVisible) loadShelf(shelfQuery);
                }
                if (v2SyncDialog != null) v2SyncDialog.render(finalStatus, false);
                if (finalFailure != null) {
                    setShelfStatus("同步操作（" + label + "）失败：" + errorText(finalFailure));
                }
            });
        });
    }

    private void exportSyncSnapshotViaSaf() {
        if (core == null || syncExecutor == null) return;
        syncExecutor.execute(() -> {
            try {
                String json = core.syncExportSnapshot(System.currentTimeMillis());
                File file = writeExportFile(json, "exreader-sync-snapshot.json");
                postUi(() -> launchSaveDocument(file, "exreader-sync-snapshot.json",
                        "application/json"));
            } catch (Throwable error) {
                postUi(() -> setShelfStatus("导出快照失败：" + errorText(error)));
            }
        });
    }

    private void importSyncSnapshotViaSaf() {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .setType("*/*")
                .putExtra(Intent.EXTRA_MIME_TYPES, new String[]{"application/json", "text/plain"});
        try {
            startActivityForResult(intent, REQUEST_IMPORT_SYNC);
        } catch (ActivityNotFoundException error) {
            setShelfStatus("系统没有可用的文件选择器");
        }
    }

    private void handleSyncSnapshotImportUri(final Uri uri) {
        if (core == null || syncExecutor == null) return;
        executeSyncWork("import-snapshot", () -> {
            final int maxBytes = 8 * 1024 * 1024;
            try (InputStream input = getContentResolver().openInputStream(uri);
                 ByteArrayOutputStream output = new ByteArrayOutputStream()) {
                if (input == null) throw new IOException("无法打开所选快照文件");
                byte[] buffer = new byte[16384];
                int total = 0;
                int read;
                while ((read = input.read(buffer)) != -1) {
                    total += read;
                    if (total > maxBytes) throw new IOException("快照文件超过 8 MiB 上限");
                    output.write(buffer, 0, read);
                }
                String raw = new String(output.toByteArray(), StandardCharsets.UTF_8);
                ExReader2Core.SyncReport report = core.syncImportSnapshot(
                        raw, System.currentTimeMillis());
                if (!report.ok) {
                    throw new IOException(report.error.isEmpty() ? "快照无效" : report.error);
                }
            } catch (IOException error) {
                throw new IllegalStateException(error.getMessage(), error);
            }
        });
    }

    // ---- Opt-in WebDAV sync -------------------------------------------------------------------

    @Override public void prepareOriginals(final HostTask task, final Runnable done,
                                           final Consumer<Throwable> failed) {
        final ExecutorService owner = worker;
        if (owner == null || destroyed) {
            failed.accept(new HostTask.Cancelled());
            return;
        }
        owner.execute(() -> {
            try {
                task.check();
                if (store == null) throw new IOException("书库仍在打开");
                store.stageSyncOriginals(new File(getFilesDir(), "sync-originals"),
                        getSharedPreferences("sync-requests", MODE_PRIVATE), task);
                task.check();
                done.run();
            } catch (Throwable error) {
                failed.accept(error);
            }
        });
    }

    @Override public void projectionChanged() {
        if (worker == null || core == null) return;
        worker.execute(() -> {
            try {
                ExReader2Core.Snapshot updated = core.snapshot();
                snapshot = updated;
                latestSettings = updated.settings.copy();
                postUi(() -> {
                    onCoreSnapshotOnUi(updated);
                    loadShelf(shelfQuery);
                });
            } catch (Throwable ignored) { }
        });
    }

    @Override public void receive(final NativeSync.RemoteBook book, final File cached,
                                  final HostTask task, final Consumer<Long> done,
                                  final Consumer<Throwable> failed) {
        final ExecutorService owner = worker;
        if (owner == null || destroyed || pageBusy) {
            failed.accept(new IllegalStateException("请先完成当前操作"));
            return;
        }
        owner.execute(() -> {
            synchronized (IntentJournal.LOCK) {
                try {
                    task.check();
                    if (destroyed || store == null) throw new HostTask.Cancelled();
                    if (new IntentJournal(getSharedPreferences("organization", MODE_PRIVATE)).read() != null) {
                        throw new IOException("请先恢复本地修改，再接收云端书籍");
                    }
                    String sort = java.text.Normalizer.normalize(book.title,
                            java.text.Normalizer.Form.NFC);
                    String product = new File(getFilesDir(), "reader-catalog.db").getAbsolutePath();
                    String[] selected = NativeSync.project(product, book.key, book.revision, sort);
                    if (selected == null || selected.length != 7
                            || !selected[1].equals(book.key) || !selected[0].equals(book.format)
                            || Long.parseLong(selected[4]) != book.bytes) {
                        throw new IOException("书籍的同步记录已改变，请刷新后重试");
                    }
                    if (cached.length() != book.bytes
                            || !BookStore.syncFileHash(cached, task).equals(book.sha)) {
                        throw new IOException("接收的原件校验失败");
                    }
                    long mapped = Long.parseLong(selected[6]);
                    if (mapped > 0) {
                        store.verifySource(mapped, book.sha, book.bytes, task);
                        task.check();
                        postUi(() -> loadShelf(shelfQuery));
                        done.accept(mapped);
                        return;
                    }
                    task.check();
                    int format = 0;
                    for (int candidate = NativeLibrary.FORMAT_TXT;
                         candidate <= NativeLibrary.FORMAT_CBZ; candidate++) {
                        ExReader2Core.Spec spec = ExReader2Core.specForSdkCode(candidate);
                        if (spec != null && spec.id.equalsIgnoreCase(book.format)) {
                            format = candidate;
                            break;
                        }
                    }
                    if (format == 0) throw new IOException("暂不支持这种书籍格式");
                    if (book.bytes > ExReader2Core.specForSdkCode(format).maxBytes)
                        throw new IOException("原件大小超出格式上限");
                    boolean large = book.bytes > NativeLarge.SMALL_LIMIT;
                    NativeLibrary.ImportResult imported = large
                            ? NativeLarge.importFile(store.nativeLibrary(), cached.getAbsolutePath(),
                                    format, book.title, task)
                            : store.importFile(cached.getAbsolutePath(), format, book.title);
                    BookStore.VerifiedSource verified = store.verifySource(imported.id, book.sha,
                            book.bytes, task);
                    if (verified.book.format != format) throw new IOException("原件格式不一致");
                    final int finalFormat = format;
                    task.commit(() -> {
                        NativeSync.project(product, book.key, book.revision, sort);
                        if (!prefs.edit().putString("v2_path_" + imported.id, large ? null : cached.getAbsolutePath())
                                .putLong("v2_size_" + imported.id, book.bytes).commit()) {
                            throw new IOException("接收记录保存失败，可重试");
                        }
                        store.finalizeImport(verified);
                        ExReader2Core.Spec spec = ExReader2Core.specForSdkCode(finalFormat);
                        if (spec == null || !core.upsertBook(verified.sha256, book.title,
                                verified.book.author, spec.id, verified.bytes, imported.id,
                                System.currentTimeMillis())) throw new IOException("无法保存接收记录");
                        ExReader2Core.Snapshot updated = core.snapshot();
                        snapshot = updated;
                        latestSettings = updated.settings.copy();
                    });
                    if (large) NativeLarge.cache(this, format, cached.getAbsolutePath(),
                            verified.bytes, verified.sha256, null);
                    final ExReader2Core.Snapshot refreshed = snapshot;
                    postUi(() -> {
                        onCoreSnapshotOnUi(refreshed);
                        loadShelf(shelfQuery);
                        setShelfStatus("已接收《" + book.title + "》");
                        requestNextCover();
                    });
                    done.accept(imported.id);
                } catch (Throwable error) {
                    failed.accept(error);
                }
            }
        });
    }

    // ---- Speech & full screen -----------------------------------------------------------------

    private String currentPageSpeechText() {
        if (current == null || current.text == null || current.text.length == 0) return "";
        long base = current.fixed ? 0 : current.textBase;
        long start = Math.max(0, current.start - base);
        long end = Math.min(current.text.length, current.end - base);
        if (end <= start) return "";
        String text = ReflowSession.slice(current.text, start, end);
        if (text.length() > 20000) text = text.substring(0, 20000);
        return text.trim();
    }

    private void toggleSpeech() {
        if (ttsSpeaking) {
            stopSpeech();
            setReaderStatus("已停止朗读");
            return;
        }
        String text = currentPageSpeechText();
        if (text.isEmpty()) {
            setReaderStatus("当前页面没有可朗读的文字");
            return;
        }
        ttsPendingText = text;
        if (tts == null) {
            tts = new TextToSpeech(getApplicationContext(), status -> runOnUiThread(() -> {
                ttsReady = status == TextToSpeech.SUCCESS;
                if (!ttsReady) {
                    ttsPendingText = null;
                    setReaderStatus("系统朗读引擎不可用");
                    return;
                }
                int language = tts.setLanguage(Locale.CHINA);
                if (language == TextToSpeech.LANG_MISSING_DATA
                        || language == TextToSpeech.LANG_NOT_SUPPORTED) {
                    language = tts.setLanguage(Locale.getDefault());
                }
                tts.setSpeechRate(0.95f);
                tts.setOnUtteranceProgressListener(new UtteranceProgressListener() {
                    @Override public void onStart(String utteranceId) {
                        runOnUiThread(() -> {
                            ttsSpeaking = true;
                            if (actionSpeak != null) actionSpeak.setText("停止朗读");
                        });
                    }
                    @Override public void onDone(String utteranceId) {
                        runOnUiThread(() -> {
                            if (!ttsSpeaking) return;
                            ttsSpeaking = false;
                            if (actionSpeak != null) actionSpeak.setText("朗读");
                            setReaderStatus("朗读完成");
                        });
                    }
                    @Override public void onError(String utteranceId) {
                        runOnUiThread(() -> {
                            ttsSpeaking = false;
                            if (actionSpeak != null) actionSpeak.setText("朗读");
                            setReaderStatus("朗读失败，请检查系统语音引擎");
                        });
                    }
                });
                speakPending();
            }));
            setReaderStatus("正在准备系统朗读…");
        } else if (ttsReady) {
            speakPending();
        } else {
            setReaderStatus("正在准备系统朗读…");
        }
    }

    private void speakPending() {
        if (!ttsReady || tts == null || ttsPendingText == null) return;
        String text = ttsPendingText;
        ttsPendingText = null;
        int result = tts.speak(text, TextToSpeech.QUEUE_FLUSH, null, "exr2-page");
        if (result == TextToSpeech.ERROR) {
            setReaderStatus("无法启动系统朗读");
            return;
        }
        ttsSpeaking = true;
        if (actionSpeak != null) actionSpeak.setText("停止朗读");
        setReaderStatus("正在朗读当前页");
    }

    private void stopSpeech() {
        if (tts != null) {
            try { tts.stop(); } catch (Throwable ignored) { }
        }
        ttsSpeaking = false;
        ttsPendingText = null;
        if (actionSpeak != null) actionSpeak.setText("朗读");
    }

    private void toggleFullscreen() {
        if (current == null) return;
        applyImmersive(!immersive);
    }

    private void applyImmersive(boolean enabled) {
        immersive = enabled;
        Window window = getWindow();
        View decor = window.getDecorView();
        if (enabled) {
            window.addFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN);
            decor.setSystemUiVisibility(View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                    | View.SYSTEM_UI_FLAG_FULLSCREEN | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                    | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                    | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                    | View.SYSTEM_UI_FLAG_LAYOUT_STABLE);
            getWindow().setStatusBarColor(Color.TRANSPARENT);
            getWindow().setNavigationBarColor(Color.TRANSPARENT);
        } else {
            window.clearFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN);
            int flags = View.SYSTEM_UI_FLAG_VISIBLE;
            if (!themeDark) flags |= View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
            decor.setSystemUiVisibility(flags);
            getWindow().setStatusBarColor(colorBackground);
            getWindow().setNavigationBarColor(colorBackground);
        }
        if (actionFullscreen != null) actionFullscreen.setText(enabled ? "退出全屏" : "全屏");
    }

    @Override public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        applyTheme();
        if (readerVisible && current != null && displayedSettings.theme == 4
                && !current.fixed && !pageBusy) {
            applySettings(currentSettings());
        }
    }
}
