// SPDX-License-Identifier: MIT
package org.exreader.host;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Context;
import android.os.Bundle;
import android.os.SystemClock;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.File;
import java.io.FileOutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;

/**
 * Real on-device contract checks for the shared C++20 EXReader 2.0 client core
 * through its Android JNI bridge. Runs without AndroidX dependencies in the
 * production application package.
 */
public final class ExReader2ContractTest extends Instrumentation {
    private static final String SHA1 =
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    private static final String SHA2 =
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    private Context context;
    private final List<JSONObject> checks = new ArrayList<>();
    private int failed;
    private String fatal = "";

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        String selected = arguments == null ? null : arguments.getString("class");
        if (selected != null && !getClass().getName().equals(selected)) {
            Bundle result = new Bundle();
            result.putString("shortMsg", "Unexpected client2 instrumentation class");
            finish(Activity.RESULT_CANCELED, result);
            return;
        }
        start();
    }

    private interface Check {
        void run() throws Exception;
    }

    private void attempt(String name, Check check) {
        JSONObject row = new JSONObject();
        try {
            check.run();
            row.put("name", name);
            row.put("passed", true);
        } catch (Throwable error) {
            failed++;
            try {
                row.put("name", name);
                row.put("passed", false);
                row.put("error", String.valueOf(error));
                row.put("stack", Log.getStackTraceString(error));
            } catch (Throwable writeError) {
                // Serialization must never mask the original failure: keep the
                // check marked failed and carry both diagnostics into "fatal".
                fatal += "\ncheck " + name + " failed: " + error
                        + "\n" + Log.getStackTraceString(error)
                        + "\nfailure record could not be serialized: " + writeError
                        + "\n" + Log.getStackTraceString(writeError);
                return;
            }
        }
        synchronized (checks) {
            checks.add(row);
        }
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    private static void requireContains(String text, String needle, String message) {
        require(text != null && text.contains(needle), message + " (missing " + needle + ")");
    }

    private File newDirectory(String prefix) {
        File directory = new File(context.getCacheDir(),
                prefix + "-" + SystemClock.elapsedRealtimeNanos());
        require(directory.mkdirs() || directory.isDirectory(), "cannot create test directory");
        return directory;
    }

    @Override public void onStart() {
        super.onStart();
        context = getTargetContext();
        long started = SystemClock.elapsedRealtime();
        try {
            attempt("versionAndNineFormats", this::versionAndNineFormats);
            attempt("formatDetection", this::formatDetection);
            attempt("settingsClampAndPalette", this::settingsClampAndPalette);
            attempt("shelfLifecycleAndPersistence", this::shelfLifecycleAndPersistence);
            attempt("annotationExportAndPersistence", this::annotationExportAndPersistence);
            attempt("statisticsReportPrivacyAndPersistence", this::statisticsReportPrivacyAndPersistence);
            attempt("comicSpreadAndCrop", this::comicSpreadAndCrop);
            attempt("corruptStateBackup", this::corruptStateBackup);
        } catch (Throwable error) {
            failed++;
            fatal = String.valueOf(error) + "\n" + Log.getStackTraceString(error);
        }
        try {
            JSONObject report = new JSONObject();
            report.put("schema", 1);
            report.put("package", context.getPackageName());
            report.put("version", ExReader2Core.version());
            report.put("passed", failed == 0 && fatal.isEmpty());
            report.put("failedCount", failed);
            report.put("elapsedMs", SystemClock.elapsedRealtime() - started);
            report.put("checks", new JSONArray(checks));
            if (!fatal.isEmpty()) report.put("fatal", fatal);
            byte[] bytes = report.toString(2).getBytes(StandardCharsets.UTF_8);
            writeReport(new File(context.getFilesDir(), "client2-contract-report.json"), bytes);
            File external = context.getExternalFilesDir(null);
            if (external != null) {
                if (!external.isDirectory()) external.mkdirs();
                writeReport(new File(external, "client2-contract-report.json"), bytes);
            }
        } catch (Throwable reportError) {
            failed++;
            fatal += "\nreport write failed: " + reportError;
        }
        Bundle result = new Bundle();
        result.putString("stream", "\nEXReader 2.0 client core checks: "
                + checks.size() + " run, " + failed + " failed\n");
        if (failed != 0 || !fatal.isEmpty()) {
            result.putString("shortMsg", fatal.isEmpty() ? failed + " client core checks failed" : fatal);
        }
        finish(failed == 0 && fatal.isEmpty() ? Activity.RESULT_OK : Activity.RESULT_CANCELED, result);
    }

    private static void writeReport(File target, byte[] bytes) throws Exception {
        File temp = new File(target.getPath() + ".tmp");
        try (FileOutputStream output = new FileOutputStream(temp)) {
            output.write(bytes);
            output.getFD().sync();
        }
        if (target.exists() && !target.delete()) throw new IllegalStateException("cannot replace report");
        if (!temp.renameTo(target)) throw new IllegalStateException("cannot publish report");
    }

    private void versionAndNineFormats() {
        require("2.0.0".equals(ExReader2Core.version()), "client core version must be 2.0.0");
        List<ExReader2Core.Spec> formats = ExReader2Core.supportedFormats();
        require(formats.size() == 9, "expected nine formats, got " + formats.size());
        boolean pdf = false, epub = false, cbz = false, txt = false;
        for (ExReader2Core.Spec spec : formats) {
            require(spec.id != null && !spec.id.isEmpty(), "format id");
            require(spec.sdkCode >= 1 && spec.sdkCode <= 9, "format sdkCode");
            require(spec.maxBytes == 32L << 20, "32 MiB format limit");
            if (spec.id.equals("pdf")) {
                pdf = spec.fixed && spec.searchable && !spec.pageTheme;
            } else if (spec.id.equals("epub")) {
                epub = !spec.fixed && spec.searchable && spec.pageTheme;
            } else if (spec.id.equals("cbz")) {
                cbz = spec.fixed && !spec.searchable && !spec.pageTheme;
            } else if (spec.id.equals("txt")) {
                txt = !spec.fixed && spec.searchable && spec.pageTheme;
            }
        }
        require(pdf && epub && cbz && txt, "format capability flags");
    }

    private void formatDetection() {
        require("pdf".equals(ExReader2Core.detectFormat("Guide.PDF", "", new byte[0])),
                "extension detection");
        require("epub".equals(ExReader2Core.detectFormat("book.bin",
                "application/epub+zip", new byte[0])), "mime detection");
        byte[] pdf = {'%', 'P', 'D', 'F', '-', '1', '.', '7'};
        require("pdf".equals(ExReader2Core.detectFormat("unknown.bin",
                "application/octet-stream", pdf)), "pdf magic detection");
        byte[] html = "<!DOCTYPE html><html></html>".getBytes(StandardCharsets.UTF_8);
        require("html".equals(ExReader2Core.detectFormat("unknown.bin", "", html)),
                "html magic detection");
        require("".equals(ExReader2Core.detectFormat("mystery.xyz",
                "application/octet-stream", new byte[0])), "unknown stays unknown");
    }

    private void settingsClampAndPalette() {
        ExReader2Core.Settings dirty = new ExReader2Core.Settings();
        dirty.fontPoint = 99;
        dirty.linePercent = 10;
        dirty.paragraphPoint = -4;
        dirty.marginPoint = 200;
        dirty.theme = 99;
        dirty.direction = 99;
        dirty.fixedZoomPercent = 999;
        dirty.comicLayout = 9;
        dirty.comicSafetyPermille = 900;
        dirty.dailyGoalMinutes = 999;
        try (ExReader2Core core = new ExReader2Core(newDirectory("settings"))) {
            ExReader2Core.Snapshot snapshot = core.setSettings(dirty);
            ExReader2Core.Settings s = snapshot.settings;
            require(s.fontPoint == 34 && s.linePercent == 120 && s.paragraphPoint == 0
                    && s.marginPoint == 64, "typography clamp");
            require(s.theme == 0 && s.direction == 0 && s.fixedZoomPercent == 300
                    && s.comicLayout == 0 && s.comicSafetyPermille == 80
                    && s.dailyGoalMinutes == 600, "enum/range clamp");
        }
        ExReader2Core.Palette paper = ExReader2Core.palette(0, false);
        require(paper.foreground == 0xFF2B2722 && paper.background == 0xFFF5F0E4
                && !paper.dark && paper.nativeTheme == 1, "paper palette ARGB");
        ExReader2Core.Palette night = ExReader2Core.palette(3, false);
        require(night.foreground == 0xFFE5E1D8 && night.background == 0xFF171716
                && night.dark && night.nativeTheme == 2, "night palette ARGB");
        ExReader2Core.Palette systemDark = ExReader2Core.palette(4, true);
        require(systemDark.background == 0xFF171716 && systemDark.dark
                && systemDark.nativeTheme == 3, "system dark palette");
        ExReader2Core.Palette systemLight = ExReader2Core.palette(4, false);
        require(systemLight.background == 0xFFF5F0E4 && !systemLight.dark,
                "system light palette");
    }

    private void shelfLifecycleAndPersistence() throws Exception {
        File directory = newDirectory("shelf");
        try (ExReader2Core core = new ExReader2Core(directory)) {
            require(core.upsertBook(SHA1, "  中文书  ", "作者", "epub", 1234, 7, 1000),
                    "insert epub");
            require(core.upsertBook(SHA1, "Changed", "Other", "epub", 1234, 8, 2000),
                    "duplicate upsert");
            ExReader2Core.Book book = core.snapshot().books.get("epub:" + SHA1);
            require(book != null && book.title.equals("中文书") && book.sdkId == 8,
                    "duplicate upsert preserves title and updates sdkId");
            require(core.upsertBook(SHA2, "Another PDF", "Zed", "pdf", 500, 9, 1500),
                    "insert pdf");
            require(core.setFavorite("pdf:" + SHA2, true), "favorite");
            require(core.updateProgress("epub:" + SHA1, 4, 10, 500, false, 3000),
                    "progress");
            require(core.updateBookMeta("pdf:" + SHA2, "Edited PDF", "New Author"),
                    "metadata edit");
            require(core.queryShelf(ExReader2Core.FILTER_FAVORITES,
                    ExReader2Core.SORT_TITLE, true, "").equals(
                    java.util.Collections.singletonList("pdf:" + SHA2)),
                    "favorite filter");
            require(core.queryShelf(ExReader2Core.FILTER_READING,
                    ExReader2Core.SORT_RECENT_OPENED, false, "").equals(
                    java.util.Collections.singletonList("epub:" + SHA1)),
                    "reading filter");
            require(core.queryShelf(ExReader2Core.FILTER_ALL,
                    ExReader2Core.SORT_TITLE, true, "new author").equals(
                    java.util.Collections.singletonList("pdf:" + SHA2)),
                    "author search");
            require(core.queryShelf(ExReader2Core.FILTER_ALL,
                    ExReader2Core.SORT_TITLE, true, "pdf").equals(
                    java.util.Collections.singletonList("pdf:" + SHA2)),
                    "format search");
            ExReader2Core.Book reading = core.snapshot().books.get("epub:" + SHA1);
            require(reading.progressLabel().equals("已读 50%"), "progress label");
        }
        try (ExReader2Core reopened = new ExReader2Core(directory)) {
            ExReader2Core.Snapshot snapshot = reopened.snapshot();
            require(snapshot.books.size() == 2, "two persisted books");
            ExReader2Core.Book book = snapshot.books.get("epub:" + SHA1);
            ExReader2Core.Book pdf = snapshot.books.get("pdf:" + SHA2);
            require(book.progressPermille == 500 && book.sdkId == 8, "persisted progress");
            require(pdf.favorite && pdf.title.equals("Edited PDF")
                    && pdf.author.equals("New Author"), "persisted metadata");
            require(reopened.removeBook("pdf:" + SHA2) && reopened.snapshot().books.size() == 1,
                    "remove book");
        }
    }

    private void annotationExportAndPersistence() throws Exception {
        File directory = newDirectory("annotations");
        String key = "epub:" + SHA1;
        String highlightId, bookmarkId;
        String note = "我的笔记 😀";
        try (ExReader2Core core = new ExReader2Core(directory)) {
            require(core.upsertBook(SHA1, "中文书 \"quoted\"", "", "epub", 100, 1, 1),
                    "insert");
            highlightId = core.addAnnotation(key, ExReader2Core.KIND_HIGHLIGHT, 2, 1, 10, 20,
                    "Alpha \"quote\"\nsecond line", note, 42, 5000);
            require(!highlightId.isEmpty(), "highlight id");
            bookmarkId = core.addAnnotation(key, ExReader2Core.KIND_BOOKMARK, 0, 0, 0, 0,
                    "", "", 0, 5100);
            require(!bookmarkId.isEmpty(), "bookmark id");
            require(core.updateAnnotation(highlightId, 4, "updated note", 5200),
                    "update annotation");
            String markdown = core.exportAnnotations(key, "中文书", "md");
            requireContains(markdown, "# EXReader 2.0 批注与书签", "markdown header");
            requireContains(markdown, "> Alpha \"quote\"", "markdown quote");
            requireContains(markdown, "updated note", "markdown note");
            requireContains(markdown, "第 2 页", "markdown page");
            requireContains(markdown, "薰衣草", "markdown color");
            String json = core.exportAnnotations(key, "中文书", "json");
            requireContains(json, "\"schema\": \"exreader2-annotations-v1\"", "json schema");
            requireContains(json, "\"quote\": \"Alpha \\\"quote\\\"\\nsecond line\"",
                    "json quote escaping");
            requireContains(json, "\"note\": \"updated note\"", "json note");
            requireContains(json, "\"page\": 2", "json one-based page");
            require(core.removeAnnotation(bookmarkId), "remove bookmark");
            require(core.snapshot().annotationsFor(key).size() == 1, "one annotation left");
        }
        try (ExReader2Core reopened = new ExReader2Core(directory)) {
            List<ExReader2Core.Annotation> list = reopened.snapshot().annotationsFor(key);
            require(list.size() == 1 && list.get(0).id.equals(highlightId)
                    && list.get(0).note.equals("updated note")
                    && list.get(0).color == 4 && list.get(0).sdkNoteId == 42,
                    "annotation persisted");
            requireContains(reopened.exportAnnotations(key, "中文书", "md"),
                    "updated note", "persisted export");
        }
    }

    private void statisticsReportPrivacyAndPersistence() throws Exception {
        File directory = newDirectory("stats");
        final long noon = 1767268800000L; // 2026-01-01 12:00 UTC
        final String key = "epub:" + SHA1;
        final String secretQuote = "THIS_QUOTE_MUST_NOT_BE_IN_STATS";
        try (ExReader2Core core = new ExReader2Core(directory)) {
            require(core.upsertBook(SHA1, "Book", "Author", "epub", 100, 1, 1), "insert");
            core.addAnnotation(key, ExReader2Core.KIND_NOTE, 0, 0, 1, 2, secretQuote,
                    "PRIVATE_NOTE", 0, 10);
            require(core.statsAdd(key, "Book", "epub", 10, 1, 1800, 2, noon, 0),
                    "stats add 1");
            require(core.statsAdd(key, "Book", "epub", 10, 2, 30, 0, noon + 60000, 0),
                    "stats add 2");
            ExReader2Core.StatsReport report = core.statsReport(noon, 0);
            require(report.today.equals("2026-01-01"), "local date key");
            require(report.todaySeconds == 1830 && report.totalSeconds == 1830
                    && report.totalPageTurns == 2 && report.todayPageTurns == 2,
                    "today totals");
            require(report.currentStreak == 1 && report.goalDays == 1
                    && report.goalStreak == 1, "streak/goal");
            require(report.days.length() == 30 && report.books.length() == 1,
                    "report day/book arrays");
            requireContains(report.raw.toString(), "不包含正文", "privacy statement");
            require(!report.raw.toString().contains(secretQuote)
                    && !report.raw.toString().contains("PRIVATE_NOTE"),
                    "stats report excludes document/annotation content");
            String exportedJson = core.statsExport("json", noon, 0);
            String exportedMay = core.statsExport("md", noon, 0);
            requireContains(exportedJson, "\"schema\": \"exreader2-stats-v1\"", "export json");
            requireContains(exportedMay, "# EXReader 2.0 阅读统计", "export markdown");
            require(!exportedJson.contains(secretQuote) && !exportedMay.contains("PRIVATE_NOTE"),
                    "stats exports contain no private text");
            require(core.statsSetGoal(45), "set goal");
            report = core.statsReport(noon, 0);
            require(report.goalMinutes == 45, "goal reflected in report");
            require(core.statsClear(), "clear stats");
            require(core.statsReport(noon, 0).totalSeconds == 0, "stats cleared");
        }
        try (ExReader2Core reopened = new ExReader2Core(directory)) {
            ExReader2Core.StatsReport report = reopened.statsReport(noon, 0);
            require(report.goalMinutes == 45 && report.totalSeconds == 0
                    && reopened.snapshot().settings.dailyGoalMinutes == 45,
                    "stats goal persisted and stats empty");
        }
    }

    private void comicSpreadAndCrop() {
        boolean[] wide = new boolean[6];
        wide[2] = true;
        int[] spread = ExReader2Core.comicSpread(6, true, 4, wide);
        require(spread != null && spread.length == 2 && spread[0] == 3 && spread[1] == 4,
                "spread at page 4");
        int[] wideSpread = ExReader2Core.comicSpread(6, true, 2, wide);
        require(wideSpread != null && wideSpread.length == 1 && wideSpread[0] == 2,
                "wide page alone");
        int[] invalid = ExReader2Core.comicSpread(6, true, 99, wide);
        require(invalid == null || invalid.length == 0, "invalid page spread empty");
        int width = 100, height = 100;
        int[] pixels = new int[width * height];
        java.util.Arrays.fill(pixels, 0xFFFFFFFF);
        for (int y = 20; y < 80; y++) {
            for (int x = 20; x < 80; x++) pixels[y * width + x] = 0xFF0A0A0A;
        }
        float[] crop = ExReader2Core.comicCrop(pixels, width, height, 20, true, false);
        require(crop != null && crop.length == 4, "crop box returned");
        require(crop[0] >= 0.15f && crop[0] <= 0.21f && crop[2] >= 0.79f && crop[2] <= 0.85f
                && crop[1] <= 0.21f && crop[3] >= 0.79f, "white border crop with safety");
        require(ExReader2Core.comicCrop(pixels, width, height, 20, false, false) == null,
                "auto crop disabled");
        require(ExReader2Core.comicCrop(pixels, width, height, 20, true, true) == null,
                "show original disables crop");
    }

    private void corruptStateBackup() throws Exception {
        File directory = newDirectory("corrupt");
        require(directory.isDirectory(), "dir");
        try (FileOutputStream output = new FileOutputStream(new File(directory, "client-state.json"))) {
            output.write("{ this is not valid json".getBytes(StandardCharsets.UTF_8));
        }
        try (ExReader2Core core = new ExReader2Core(directory)) {
            ExReader2Core.Snapshot snapshot = core.snapshot();
            require(snapshot.corrupt && !snapshot.notice.isEmpty(),
                    "corrupt state detected and reported");
            require(snapshot.books.isEmpty() && snapshot.settings.fontPoint == 24,
                    "safe defaults after corrupt state");
            require(new File(directory, "client-state.corrupt.json").isFile(),
                    "corrupt state backed up");
            require(core.upsertBook(SHA1, "Recovered", "", "txt", 50, 2, 9),
                    "store usable after corrupt backup");
        }
    }
}
