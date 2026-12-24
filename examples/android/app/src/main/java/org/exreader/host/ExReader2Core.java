// SPDX-License-Identifier: MIT
package org.exreader.host;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Java facade over the portable C++20 EXReader 2.0 client core. All product state
 * (settings, library metadata, bookmarks, annotations, reading statistics, comic
 * spread/crop decisions and export formatting) is owned by that shared core and
 * reached through {@code libexreader2_client.so}. The callers keep all disk I/O and
 * SDK work on the existing single host worker.
 */
final class ExReader2Core implements AutoCloseable {
    static {
        System.loadLibrary("exreader2_client");
    }

    static final int FILTER_ALL = 0, FILTER_READING = 1, FILTER_FAVORITES = 2, FILTER_FINISHED = 3;
    static final int SORT_RECENT_OPENED = 0, SORT_RECENT_ADDED = 1, SORT_TITLE = 2, SORT_PROGRESS = 3;
    static final int KIND_HIGHLIGHT = 0, KIND_NOTE = 1, KIND_BOOKMARK = 2, KIND_PAGE_NOTE = 3;
    static final String[] COLOR_NAMES = {"琥珀黄", "青柠绿", "天空蓝", "珊瑚粉", "薰衣草"};
    static final int[] COLOR_RGB = {0xF6D25B, 0x7FD18B, 0x79B8F7, 0xF59AB3, 0xC3A0F5};

    static final class Spec {
        final String id, label;
        final int sdkCode;
        final boolean fixed, searchable, pageTheme;
        final long maxBytes;
        final List<String> extensions;

        Spec(JSONObject source) {
            id = source.optString("id");
            label = source.optString("label");
            sdkCode = source.optInt("sdkCode");
            fixed = source.optBoolean("fixed");
            searchable = source.optBoolean("searchable");
            pageTheme = source.optBoolean("pageTheme");
            maxBytes = source.optLong("maxBytes", 32L << 20);
            List<String> values = new ArrayList<>();
            JSONArray array = source.optJSONArray("extensions");
            if (array != null) {
                for (int i = 0; i < array.length(); i++) values.add(array.optString(i));
            }
            extensions = values;
        }

        String extensionText() {
            StringBuilder text = new StringBuilder();
            for (String extension : extensions) {
                if (text.length() > 0) text.append("/");
                text.append(extension.toUpperCase(Locale.ROOT));
            }
            return text.toString();
        }
    }

    static final class Settings {
        int fontPoint = 24;
        int linePercent = 160;
        int paragraphPoint = 12;
        int marginPoint = 48;
        int theme = 0;
        boolean originalColors = false;
        int direction = 0;
        int fixedZoomPercent = 100;
        int comicLayout = 0;
        boolean comicRtl = false;
        boolean comicCoverAlone = true;
        boolean comicAutoCrop = false;
        boolean comicShowOriginal = false;
        int comicSafetyPermille = 15;
        int dailyGoalMinutes = 30;
        boolean saveHistory = true;

        static Settings from(JSONObject source) {
            Settings value = new Settings();
            if (source == null) return value;
            value.fontPoint = source.optInt("fontPoint", 24);
            value.linePercent = source.optInt("linePercent", 160);
            value.paragraphPoint = source.optInt("paragraphPoint", 12);
            value.marginPoint = source.optInt("marginPoint", 48);
            value.theme = source.optInt("theme", 0);
            value.originalColors = source.optBoolean("originalColors", false);
            value.direction = source.optInt("direction", 0);
            value.fixedZoomPercent = source.optInt("fixedZoomPercent", 100);
            value.comicLayout = source.optInt("comicLayout", 0);
            value.comicRtl = source.optBoolean("comicRtl", false);
            value.comicCoverAlone = source.optBoolean("comicCoverAlone", true);
            value.comicAutoCrop = source.optBoolean("comicAutoCrop", false);
            value.comicShowOriginal = source.optBoolean("comicShowOriginal", false);
            value.comicSafetyPermille = source.optInt("comicSafetyPermille", 15);
            value.dailyGoalMinutes = source.optInt("dailyGoalMinutes", 30);
            value.saveHistory = source.optBoolean("saveHistory", true);
            return value;
        }

        Settings copy() {
            Settings value = new Settings();
            value.fontPoint = fontPoint;
            value.linePercent = linePercent;
            value.paragraphPoint = paragraphPoint;
            value.marginPoint = marginPoint;
            value.theme = theme;
            value.originalColors = originalColors;
            value.direction = direction;
            value.fixedZoomPercent = fixedZoomPercent;
            value.comicLayout = comicLayout;
            value.comicRtl = comicRtl;
            value.comicCoverAlone = comicCoverAlone;
            value.comicAutoCrop = comicAutoCrop;
            value.comicShowOriginal = comicShowOriginal;
            value.comicSafetyPermille = comicSafetyPermille;
            value.dailyGoalMinutes = dailyGoalMinutes;
            value.saveHistory = saveHistory;
            return value;
        }

        @Override public boolean equals(Object other) {
            if (!(other instanceof Settings)) return false;
            Settings value = (Settings) other;
            return fontPoint == value.fontPoint && linePercent == value.linePercent
                    && paragraphPoint == value.paragraphPoint && marginPoint == value.marginPoint
                    && theme == value.theme && originalColors == value.originalColors
                    && direction == value.direction && fixedZoomPercent == value.fixedZoomPercent
                    && comicLayout == value.comicLayout && comicRtl == value.comicRtl
                    && comicCoverAlone == value.comicCoverAlone
                    && comicAutoCrop == value.comicAutoCrop
                    && comicShowOriginal == value.comicShowOriginal
                    && comicSafetyPermille == value.comicSafetyPermille
                    && dailyGoalMinutes == value.dailyGoalMinutes
                    && saveHistory == value.saveHistory;
        }

        @Override public int hashCode() {
            return java.util.Objects.hash(fontPoint, linePercent, paragraphPoint, marginPoint,
                    theme, originalColors, direction, fixedZoomPercent, comicLayout, comicRtl,
                    comicCoverAlone, comicAutoCrop, comicShowOriginal, comicSafetyPermille,
                    dailyGoalMinutes, saveHistory);
        }
    }

    static final class Book {
        final String key, sha256, title, author, series, format;
        final int seriesIndex;
        final List<String> tags;
        final long bytes, sdkId, addedAt, lastOpenedAt, metaUpdatedAt, readingUpdatedAt;
        final boolean favorite, metaEdited, finished, isFlow;
        final int page, totalPages, progressPermille, flowPart, rotation, zoomMode;
        final long flowOffset;
        final float fraction, ratio, pan;

        Book(JSONObject source) {
            key = source.optString("key");
            sha256 = source.optString("sha256");
            title = source.optString("title");
            author = source.optString("author");
            series = source.optString("series");
            seriesIndex = source.optInt("seriesIndex", 0);
            List<String> loadedTags = new ArrayList<>();
            JSONArray tagArr = source.optJSONArray("tags");
            if (tagArr != null) {
                for (int i = 0; i < tagArr.length(); i++) {
                    String tag = tagArr.optString(i, "");
                    if (!tag.isEmpty()) loadedTags.add(tag);
                }
            }
            tags = loadedTags;
            format = source.optString("format");
            bytes = source.optLong("bytes");
            sdkId = source.optLong("sdkId");
            favorite = source.optBoolean("favorite");
            metaEdited = source.optBoolean("metaEdited");
            metaUpdatedAt = source.optLong("metaUpdatedAt");
            addedAt = source.optLong("addedAt");
            lastOpenedAt = source.optLong("lastOpenedAt");
            page = source.optInt("page");
            totalPages = source.optInt("totalPages");
            progressPermille = source.optInt("progressPermille");
            finished = source.optBoolean("finished");
            isFlow = source.optBoolean("isFlow");
            flowPart = source.optInt("flowPart", -1);
            flowOffset = source.optLong("flowOffset", 0L);
            rotation = source.optInt("rotation", 0);
            fraction = (float) (source.optLong("fractionMicros", 500000L) / 1_000_000.0);
            ratio = (float) (source.optLong("ratioMicros", 1_000_000L) / 1_000_000.0);
            pan = (float) (source.optLong("panMicros", 500000L) / 1_000_000.0);
            zoomMode = source.optInt("zoomMode", 1);
            readingUpdatedAt = source.optLong("readingUpdatedAt");
        }

        String tagsCsv() {
            StringBuilder out = new StringBuilder();
            for (String tag : tags) {
                if (out.length() > 0) out.append("、");
                out.append(tag);
            }
            return out.toString();
        }

        String progressLabel() {
            if (finished) return "已读完";
            if (lastOpenedAt == 0 && page == 0 && progressPermille == 0
                    && !(isFlow && flowPart >= 0)) return "未开始";
            if (!finished && progressPermille == 0 && (lastOpenedAt > 0 || (isFlow && flowPart >= 0)))
                return "阅读中";
            int percent = Math.max(0, Math.min(100, Math.round(progressPermille / 10f)));
            return "已读 " + percent + "%";
        }
    }

    static final class Annotation {
        final String id, bookKey, pageLabel, chapter, prefix, suffix, quote, note;
        final int kind, color, page, endPage, part;
        final boolean isFlow, quoteRedacted;
        final long start, end, byteStart, byteEnd, charStart, charEnd;
        final long sdkNoteId, createdAt, updatedAt;
        final int spanCount;

        Annotation(JSONObject source) {
            id = source.optString("id");
            bookKey = source.optString("bookKey");
            kind = source.optInt("kind");
            color = source.optInt("color");
            page = source.optInt("page");
            endPage = source.optInt("endPage", page);
            start = source.optLong("start");
            end = source.optLong("end");
            isFlow = source.optBoolean("isFlow");
            quoteRedacted = source.optBoolean("quoteRedacted");
            part = source.optInt("part", -1);
            byteStart = source.optLong("byteStart");
            byteEnd = source.optLong("byteEnd");
            charStart = source.optLong("charStart");
            charEnd = source.optLong("charEnd");
            pageLabel = source.optString("pageLabel");
            chapter = source.optString("chapter");
            prefix = quoteRedacted ? "" : source.optString("prefix");
            suffix = quoteRedacted ? "" : source.optString("suffix");
            quote = quoteRedacted ? "" : source.optString("quote");
            note = source.optString("note");
            sdkNoteId = source.optLong("sdkNoteId");
            createdAt = source.optLong("createdAt");
            updatedAt = source.optLong("updatedAt");
            JSONArray spansArr = source.optJSONArray("spans");
            spanCount = spansArr == null ? 0 : spansArr.length();
        }

        boolean isFlowBookmark() {
            return kind == KIND_BOOKMARK && isFlow && part >= 0;
        }

        long effectiveFlowStart() {
            return byteStart > 0 ? byteStart : Math.max(0L, start);
        }

        long effectiveFlowEnd() {
            long s = effectiveFlowStart();
            long e = byteEnd > 0 ? byteEnd : Math.max(s, end);
            return Math.max(s, e);
        }

        String kindLabel() {
            switch (kind) {
                case KIND_HIGHLIGHT: return "高亮";
                case KIND_NOTE: return "笔记";
                case KIND_BOOKMARK: return "书签";
                case KIND_PAGE_NOTE: return "页面笔记";
                default: return "标注";
            }
        }
    }

    static final class Snapshot {
        final Settings settings;
        final Map<String, Book> books;
        final List<Annotation> annotations;
        final boolean corrupt;
        final String notice;

        Snapshot(JSONObject source) throws JSONException {
            settings = Settings.from(source.optJSONObject("settings"));
            books = new LinkedHashMap<>();
            JSONArray bookArray = source.optJSONArray("books");
            if (bookArray != null) {
                for (int i = 0; i < bookArray.length(); i++) {
                    Book book = new Book(bookArray.getJSONObject(i));
                    if (!book.key.isEmpty()) books.put(book.key, book);
                }
            }
            annotations = new ArrayList<>();
            JSONArray annotationArray = source.optJSONArray("annotations");
            if (annotationArray != null) {
                for (int i = 0; i < annotationArray.length(); i++) {
                    annotations.add(new Annotation(annotationArray.getJSONObject(i)));
                }
            }
            corrupt = source.optBoolean("corrupt");
            notice = source.optString("notice");
        }

        List<Annotation> annotationsFor(String bookKey) {
            List<Annotation> result = new ArrayList<>();
            for (Annotation annotation : annotations) {
                if (annotation.bookKey.equals(bookKey)) result.add(annotation);
            }
            return result;
        }
    }

    static final class StatsReport {
        final JSONObject raw;
        final String today;
        final int goalMinutes;
        final long totalSeconds, todaySeconds, weekSeconds, monthSeconds;
        final int totalPageTurns, todayPageTurns, activeDays, currentStreak, longestStreak;
        final int goalDays, goalStreak, totalBooks;
        final JSONArray days, books;

        StatsReport(JSONObject source) {
            raw = source;
            today = source.optString("today");
            goalMinutes = source.optInt("dailyGoalMinutes", 30);
            JSONObject summary = source.optJSONObject("summary");
            if (summary == null) summary = new JSONObject();
            totalSeconds = summary.optLong("totalSeconds");
            todaySeconds = summary.optLong("todaySeconds");
            weekSeconds = summary.optLong("weekSeconds");
            monthSeconds = summary.optLong("monthSeconds");
            totalPageTurns = summary.optInt("totalPageTurns");
            todayPageTurns = summary.optInt("todayPageTurns");
            activeDays = summary.optInt("activeDays");
            currentStreak = summary.optInt("currentStreak");
            longestStreak = summary.optInt("longestStreak");
            goalDays = summary.optInt("goalDays");
            goalStreak = summary.optInt("goalStreak");
            totalBooks = summary.optInt("totalBooks");
            days = source.optJSONArray("days") == null ? new JSONArray() : source.optJSONArray("days");
            books = source.optJSONArray("books") == null ? new JSONArray() : source.optJSONArray("books");
        }
    }

    static final class Palette {
        final int foreground, background, nativeTheme;
        final boolean dark;

        Palette(int[] values) {
            foreground = toArgb(values[0]);
            background = toArgb(values[1]);
            dark = values[2] != 0;
            nativeTheme = values[3];
        }

        // The portable core serializes 0xRRGGBBAA; Android drawing APIs use 0xAARRGGBB.
        private static int toArgb(int rgba) {
            return ((rgba & 0xff) << 24) | ((rgba >>> 8) & 0x00ffffff);
        }
    }

    static final int SYNC_BACKEND_NONE = 0, SYNC_BACKEND_FOLDER = 1, SYNC_BACKEND_WEBDAV = 2;

    interface DavTransport {
        String propfind(String rootUrl) throws java.io.IOException;
        String getSnapshot(String rootUrl, String deviceId) throws java.io.IOException;
        void putSnapshot(String rootUrl, String deviceId, String json) throws java.io.IOException;
    }

    static final class SyncConflict {
        final String bookId, itemId, kind, winnerDeviceId, loserDeviceId, loserColor, loserText;
        final long winnerUpdatedAt, loserUpdatedAt, detectedAt;

        SyncConflict(JSONObject source) {
            bookId = source.optString("bookId");
            itemId = source.optString("itemId");
            kind = source.optString("kind", "note");
            winnerUpdatedAt = source.optLong("winnerUpdatedAt");
            winnerDeviceId = source.optString("winnerDeviceId");
            loserUpdatedAt = source.optLong("loserUpdatedAt");
            loserDeviceId = source.optString("loserDeviceId");
            loserColor = source.optString("loserColor", "yellow");
            loserText = source.optString("loserText");
            detectedAt = source.optLong("detectedAt");
        }
    }

    static final class SyncStatus {
        final boolean enabled, hasStoredCredential;
        final int backend, baselineBookCount, redactedCount, editedMetaCount;
        final String folderPath, webdavUrl, username, accountId, deviceId, lastSummary, lastError;
        final long seq, lastSyncAt;
        final List<SyncConflict> conflicts;

        SyncStatus(JSONObject source) {
            enabled = source.optBoolean("enabled");
            backend = source.optInt("backend", SYNC_BACKEND_NONE);
            folderPath = source.optString("folderPath");
            webdavUrl = source.optString("webdavUrl");
            username = source.optString("username");
            accountId = source.optString("accountId");
            deviceId = source.optString("deviceId");
            hasStoredCredential = source.optBoolean("hasStoredCredential");
            seq = source.optLong("seq");
            lastSyncAt = source.optLong("lastSyncAt");
            lastSummary = source.optString("lastSummary");
            lastError = source.optString("lastError");
            baselineBookCount = source.optInt("baselineBookCount");
            redactedCount = source.optInt("redactedCount");
            editedMetaCount = source.optInt("editedMetaCount");
            conflicts = new ArrayList<>();
            JSONArray array = source.optJSONArray("conflicts");
            if (array != null) {
                for (int i = 0; i < array.length(); i++) {
                    JSONObject row = array.optJSONObject(i);
                    if (row != null) conflicts.add(new SyncConflict(row));
                }
            }
        }
    }

    static final class SyncReport {
        final boolean ok, cancelled;
        final long uploadedBytes, completedAt;
        final int remoteDevices, remoteSkipped, booksPushed, booksPulled, notesMerged,
                tombstonesApplied, conflictsKept, readingUpdated, metaUpdated;
        final int booksUpdated, annotationsAdded, annotationsUpdated, annotationsRemoved,
                bookmarksAdded, bookmarksRemoved, keptConcurrent;
        final String summary, error;

        SyncReport(JSONObject source) {
            ok = source.optBoolean("ok");
            cancelled = source.optBoolean("cancelled");
            uploadedBytes = source.optLong("uploadedBytes");
            remoteDevices = source.optInt("remoteDevices");
            remoteSkipped = source.optInt("remoteSkipped");
            booksPushed = source.optInt("booksPushed");
            booksPulled = source.optInt("booksPulled");
            notesMerged = source.optInt("notesMerged");
            tombstonesApplied = source.optInt("tombstonesApplied");
            conflictsKept = source.optInt("conflictsKept");
            readingUpdated = source.optInt("readingUpdated");
            metaUpdated = source.optInt("metaUpdated");
            completedAt = source.optLong("completedAt");
            summary = source.optString("summary");
            error = source.optString("error");
            JSONObject apply = source.optJSONObject("apply");
            if (apply != null) {
                booksUpdated = apply.optInt("booksUpdated");
                annotationsAdded = apply.optInt("annotationsAdded");
                annotationsUpdated = apply.optInt("annotationsUpdated");
                annotationsRemoved = apply.optInt("annotationsRemoved");
                bookmarksAdded = apply.optInt("bookmarksAdded");
                bookmarksRemoved = apply.optInt("bookmarksRemoved");
                keptConcurrent = apply.optInt("keptConcurrent");
            } else {
                booksUpdated = annotationsAdded = annotationsUpdated = annotationsRemoved = 0;
                bookmarksAdded = bookmarksRemoved = keptConcurrent = 0;
            }
        }
    }

    private long handle;

    ExReader2Core(File directory) {
        if (directory == null) throw new IllegalArgumentException("Missing client data directory");
        handle = nativeOpen(directory.getAbsolutePath());
        if (handle == 0) throw new IllegalStateException("无法打开 EXReader 2.0 客户端数据");
    }

    private long checked() {
        if (handle == 0) throw new IllegalStateException("客户端数据存储已关闭");
        return handle;
    }

    synchronized Snapshot snapshot() {
        try {
            return new Snapshot(new JSONObject(nativeSnapshot(checked())));
        } catch (JSONException error) {
            throw new IllegalStateException("客户端状态格式无效", error);
        }
    }

    synchronized Snapshot setSettings(Settings value) {
        try {
            String snapshot = nativeSetSettings(checked(), value.fontPoint, value.linePercent,
                    value.paragraphPoint, value.marginPoint, value.theme, value.originalColors,
                    value.direction, value.fixedZoomPercent, value.comicLayout, value.comicRtl,
                    value.comicCoverAlone, value.comicAutoCrop, value.comicShowOriginal,
                    value.comicSafetyPermille, value.dailyGoalMinutes, value.saveHistory);
            return new Snapshot(new JSONObject(snapshot));
        } catch (JSONException error) {
            throw new IllegalStateException("设置保存结果无效", error);
        }
    }

    synchronized List<String> queryShelf(int filter, int sort, boolean ascending, String query) {
        try {
            JSONArray array = new JSONArray(nativeQueryShelf(checked(), filter, sort, ascending,
                    query == null ? "" : query));
            List<String> keys = new ArrayList<>();
            for (int i = 0; i < array.length(); i++) keys.add(array.optString(i));
            return keys;
        } catch (JSONException error) {
            throw new IllegalStateException("书架查询结果无效", error);
        }
    }

    synchronized boolean upsertBook(String sha256, String title, String author, String format,
                                    long bytes, long sdkId, long nowMs) {
        return nativeUpsertBook(checked(), sha256, title, author, format, bytes, sdkId, nowMs);
    }

    synchronized boolean removeBook(String key) {
        return nativeRemoveBook(checked(), key);
    }

    synchronized boolean setFavorite(String key, boolean favorite) {
        return nativeSetFavorite(checked(), key, favorite);
    }

    synchronized boolean updateBookMeta(String key, String title, String author) {
        return nativeUpdateBookMeta(checked(), key, title, author);
    }

    synchronized boolean updateBookDetails(String key, String title, String author, String series,
                                           int seriesIndex, String[] tags, boolean metaEdited,
                                           long nowMs) {
        return nativeUpdateBookDetails(checked(), key, title, author == null ? "" : author,
                series == null ? "" : series, seriesIndex,
                tags == null ? new String[0] : tags, metaEdited, nowMs);
    }

    synchronized boolean updateProgress(String key, int page, int totalPages, int permille,
                                        boolean finished, long nowMs) {
        return nativeUpdateProgress(checked(), key, page, totalPages, permille, finished, nowMs);
    }

    synchronized boolean updateFlowProgress(String key, int part, long offset, int displayPage,
                                            int permille, boolean finished, long nowMs) {
        return nativeUpdateFlowProgress(checked(), key, part, offset, displayPage, permille,
                finished, nowMs);
    }

    synchronized boolean updateFixedViewState(String key, int rotation, float fraction,
                                              float ratio, float pan, int zoomMode, long nowMs) {
        return nativeUpdateFixedViewState(checked(), key, rotation, fraction, ratio, pan,
                zoomMode, nowMs);
    }

    synchronized String addAnnotation(String bookKey, int kind, int color, int page, long start,
                                      long end, String quote, String note, long sdkNoteId,
                                      long nowMs) {
        return nativeAddAnnotation(checked(), bookKey, kind, color, page, start, end,
                quote == null ? "" : quote, note == null ? "" : note, sdkNoteId, nowMs);
    }

    synchronized String addAnnotationEx(String bookKey, int kind, int color, int page, int endPage,
                                        long start, long end, boolean isFlow, boolean quoteRedacted,
                                        int part, long byteStart, long byteEnd, long charStart,
                                        long charEnd, String pageLabel, String chapter,
                                        String prefix, String suffix, String quote, String note,
                                        long sdkNoteId, long nowMs) {
        return nativeAddAnnotationEx(checked(), bookKey, kind, color, page, endPage, start, end,
                isFlow, quoteRedacted, part, byteStart, byteEnd, charStart, charEnd,
                pageLabel == null ? "" : pageLabel, chapter == null ? "" : chapter,
                prefix == null ? "" : prefix, suffix == null ? "" : suffix,
                quote == null ? "" : quote, note == null ? "" : note, sdkNoteId, nowMs);
    }

    synchronized boolean updateAnnotation(String id, int color, String note, long nowMs) {
        return nativeUpdateAnnotation(checked(), id, color, note == null ? "" : note, nowMs);
    }

    synchronized boolean removeAnnotation(String id) {
        return nativeRemoveAnnotation(checked(), id);
    }

    synchronized String exportAnnotations(String bookKey, String title, String format) {
        return nativeExportAnnotations(checked(), bookKey, title, format);
    }

    synchronized boolean statsAdd(String bookKey, String title, String format, int totalPages,
                                  int page, long seconds, int pageTurns, long nowMs, int tzOffset) {
        return nativeStatsAdd(checked(), bookKey, title, format, totalPages, page, seconds,
                pageTurns, nowMs, tzOffset);
    }

    synchronized StatsReport statsReport(long nowMs, int tzOffset) {
        try {
            return new StatsReport(new JSONObject(nativeStatsReport(checked(), nowMs, tzOffset)));
        } catch (JSONException error) {
            throw new IllegalStateException("阅读统计结果无效", error);
        }
    }

    synchronized boolean statsSetGoal(int minutes) {
        return nativeStatsSetGoal(checked(), minutes);
    }

    synchronized boolean statsClear() {
        return nativeStatsClear(checked());
    }

    synchronized String statsExport(String format, long nowMs, int tzOffset) {
        return nativeStatsExport(checked(), format, nowMs, tzOffset);
    }

    synchronized SyncStatus syncStatus() {
        try {
            return new SyncStatus(new JSONObject(nativeSyncStatus(checked())));
        } catch (JSONException error) {
            throw new IllegalStateException("同步状态格式无效", error);
        }
    }

    synchronized SyncStatus syncConfigure(boolean enabled, int backend, String folderPath,
                                          String webdavUrl, String username,
                                          boolean hasStoredCredential, boolean allowLoopbackHttp) {
        try {
            String json = nativeSyncConfigure(checked(), enabled, backend,
                    folderPath == null ? "" : folderPath,
                    webdavUrl == null ? "" : webdavUrl,
                    username == null ? "" : username,
                    hasStoredCredential, allowLoopbackHttp);
            return new SyncStatus(new JSONObject(json));
        } catch (JSONException error) {
            throw new IllegalStateException("同步配置格式无效", error);
        }
    }

    void syncCancel() {
        long current;
        synchronized (this) {
            current = handle;
        }
        if (current != 0) nativeSyncCancel(current);
    }

    synchronized SyncStatus syncDisconnect() {
        try {
            return new SyncStatus(new JSONObject(nativeSyncDisconnect(checked())));
        } catch (JSONException error) {
            throw new IllegalStateException("断开同步状态无效", error);
        }
    }

    synchronized boolean setAnnotationRedacted(String annotationId, boolean redacted) {
        return nativeSetAnnotationRedacted(checked(), annotationId, redacted);
    }

    synchronized boolean isAnnotationRedacted(String annotationId) {
        return nativeIsAnnotationRedacted(checked(), annotationId);
    }

    SyncReport syncRunFolder(String folderPath, long nowMs) {
        long current;
        synchronized (this) {
            current = checked();
        }
        try {
            return new SyncReport(new JSONObject(nativeSyncRunFolder(current, folderPath, nowMs)));
        } catch (JSONException error) {
            throw new IllegalStateException("文件夹同步结果无效", error);
        }
    }

    SyncReport syncRunDav(String webdavUrl, String username, DavTransport transport,
                          long nowMs, boolean allowLoopbackHttp) {
        long current;
        synchronized (this) {
            current = checked();
        }
        try {
            return new SyncReport(new JSONObject(nativeSyncRunDav(
                    current, webdavUrl, username == null ? "" : username,
                    transport, nowMs, allowLoopbackHttp)));
        } catch (JSONException error) {
            throw new IllegalStateException("WebDAV 同步结果无效", error);
        }
    }

    synchronized String syncExportSnapshot(long nowMs) {
        return nativeSyncExportSnapshot(checked(), nowMs);
    }

    synchronized SyncReport syncImportSnapshot(String snapshotJson, long nowMs) {
        try {
            return new SyncReport(new JSONObject(
                    nativeSyncImportSnapshot(checked(), snapshotJson, nowMs)));
        } catch (JSONException error) {
            throw new IllegalStateException("离线快照导入结果无效", error);
        }
    }

    static String syncValidateUrl(String rawUrl, boolean allowLoopbackHttp) {
        return nativeSyncValidateUrl(rawUrl == null ? "" : rawUrl, allowLoopbackHttp);
    }

    static String syncRedactUrl(String rawUrl) {
        return nativeSyncRedactUrl(rawUrl == null ? "" : rawUrl);
    }

    @Override public synchronized void close() {
        if (handle != 0) {
            nativeClose(handle);
            handle = 0;
        }
    }

    static String version() {
        return nativeVersion();
    }

    static Spec specForSdkCode(int code) {
        for (Spec spec : supportedFormats()) {
            if (spec.sdkCode == code) return spec;
        }
        return null;
    }

    static List<Spec> supportedFormats() {
        List<Spec> result = new ArrayList<>();
        try {
            JSONArray array = new JSONArray(nativeFormats());
            for (int i = 0; i < array.length(); i++) result.add(new Spec(array.getJSONObject(i)));
        } catch (JSONException error) {
            throw new IllegalStateException("格式列表无效", error);
        }
        return result;
    }

    static String detectFormat(String fileName, String mime, byte[] head) {
        return nativeDetectFormat(fileName == null ? "" : fileName, mime == null ? "" : mime, head);
    }

    static int[] comicSpread(int pageCount, boolean coverAlone, int page, boolean[] wide) {
        return nativeComicSpread(pageCount, coverAlone, page, wide);
    }

    static float[] comicCrop(int[] argb, int width, int height, int safetyPermille,
                             boolean autoCrop, boolean showOriginal) {
        return nativeComicCrop(argb, width, height, safetyPermille, autoCrop, showOriginal);
    }

    static Palette palette(int theme, boolean systemDark) {
        return new Palette(nativeThemePalette(theme, systemDark));
    }

    private static native String nativeVersion();
    private static native String nativeFormats();
    private static native String nativeDetectFormat(String fileName, String mime, byte[] head);
    private static native long nativeOpen(String directory);
    private static native void nativeClose(long handle);
    private static native boolean nativeSave(long handle);
    private static native String nativeSnapshot(long handle);
    private static native String nativeSetSettings(long handle, int fontPoint, int linePercent,
            int paragraphPoint, int marginPoint, int theme, boolean originalColors, int direction,
            int zoomPercent, int comicLayout, boolean comicRtl, boolean comicCoverAlone,
            boolean comicAutoCrop, boolean comicShowOriginal, int comicSafetyPermille,
            int dailyGoalMinutes, boolean saveHistory);
    private static native String nativeQueryShelf(long handle, int filter, int sort,
            boolean ascending, String query);
    private static native boolean nativeUpsertBook(long handle, String sha256, String title,
            String author, String format, long bytes, long sdkId, long nowMs);
    private static native boolean nativeRemoveBook(long handle, String key);
    private static native boolean nativeSetFavorite(long handle, String key, boolean favorite);
    private static native boolean nativeUpdateBookMeta(long handle, String key, String title,
            String author);
    private static native boolean nativeUpdateBookDetails(long handle, String key, String title,
            String author, String series, int seriesIndex, String[] tags, boolean metaEdited,
            long nowMs);
    private static native boolean nativeUpdateProgress(long handle, String key, int page,
            int totalPages, int progressPermille, boolean finished, long nowMs);
    private static native boolean nativeUpdateFlowProgress(long handle, String key, int part,
            long offset, int displayPage, int progressPermille, boolean finished, long nowMs);
    private static native boolean nativeUpdateFixedViewState(long handle, String key, int rotation,
            float fraction, float ratio, float pan, int zoomMode, long nowMs);
    private static native String nativeAddAnnotation(long handle, String bookKey, int kind,
            int color, int page, long start, long end, String quote, String note,
            long sdkNoteId, long nowMs);
    private static native String nativeAddAnnotationEx(long handle, String bookKey, int kind,
            int color, int page, int endPage, long start, long end, boolean isFlow,
            boolean quoteRedacted, int part, long byteStart, long byteEnd, long charStart,
            long charEnd, String pageLabel, String chapter, String prefix, String suffix,
            String quote, String note, long sdkNoteId, long nowMs);
    private static native boolean nativeUpdateAnnotation(long handle, String id, int color,
            String note, long nowMs);
    private static native boolean nativeRemoveAnnotation(long handle, String id);
    private static native String nativeQueryAnnotations(long handle, String bookKey);
    private static native String nativeExportAnnotations(long handle, String bookKey,
            String title, String format);
    private static native boolean nativeStatsAdd(long handle, String bookKey, String title,
            String format, int totalPages, int page, long seconds, int pageTurns,
            long nowMs, int tzOffsetMinutes);
    private static native String nativeStatsReport(long handle, long nowMs, int tzOffsetMinutes);
    private static native boolean nativeStatsSetGoal(long handle, int minutes);
    private static native boolean nativeStatsClear(long handle);
    private static native String nativeStatsExport(long handle, String format, long nowMs,
            int tzOffsetMinutes);
    private static native int[] nativeComicSpread(int pageCount, boolean coverAlone, int page,
            boolean[] wide);
    private static native float[] nativeComicCrop(int[] argb, int width, int height,
            int safetyPermille, boolean autoCrop, boolean showOriginal);
    private static native int[] nativeThemePalette(int theme, boolean systemDark);
    private static native String nativeSyncValidateUrl(String rawUrl, boolean allowLoopbackHttp);
    private static native String nativeSyncRedactUrl(String rawUrl);
    private static native String nativeSyncStatus(long handle);
    private static native String nativeSyncConfigure(long handle, boolean enabled, int backend,
            String folderPath, String webdavUrl, String username, boolean hasStoredCredential,
            boolean allowLoopbackHttp);
    private static native void nativeSyncCancel(long handle);
    private static native String nativeSyncDisconnect(long handle);
    private static native boolean nativeSetAnnotationRedacted(long handle, String annotationId,
            boolean redacted);
    private static native boolean nativeIsAnnotationRedacted(long handle, String annotationId);
    private static native String nativeSyncRunFolder(long handle, String folderPath, long nowMs);
    private static native String nativeSyncRunDav(long handle, String webdavUrl, String username,
            DavTransport transport, long nowMs, boolean allowLoopbackHttp);
    private static native String nativeSyncExportSnapshot(long handle, long nowMs);
    private static native String nativeSyncImportSnapshot(long handle, String snapshotJson,
            long nowMs);
}
