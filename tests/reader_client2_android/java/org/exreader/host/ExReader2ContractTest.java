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

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;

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
            attempt("versionAndElevenFormats", this::versionAndElevenFormats);
            attempt("formatDetection", this::formatDetection);
            attempt("importFormatContracts", this::importFormatContracts);
            attempt("pptAndPptxNativeRoundTrip", this::pptAndPptxNativeRoundTrip);
            attempt("verifiedLargeIdentity", this::verifiedLargeIdentity);
            attempt("settingsClampAndPalette", this::settingsClampAndPalette);
            attempt("shelfLifecycleAndPersistence", this::shelfLifecycleAndPersistence);
            attempt("annotationExportAndPersistence", this::annotationExportAndPersistence);
            attempt("statisticsReportPrivacyAndPersistence", this::statisticsReportPrivacyAndPersistence);
            attempt("comicSpreadAndCrop", this::comicSpreadAndCrop);
            attempt("corruptStateBackup", this::corruptStateBackup);
            attempt("syncUrlValidationAndRedaction", this::syncUrlValidationAndRedaction);
            attempt("syncTwoProfilesFolderRoundTripAndTombstones", this::syncTwoProfilesFolderRoundTripAndTombstones);
            attempt("syncConflictsHistoryOptOutAndRedaction", this::syncConflictsHistoryOptOutAndRedaction);
            attempt("syncWindowsFixturePreservationAndOfflineImport", this::syncWindowsFixturePreservationAndOfflineImport);
            attempt("syncLoopbackWebDavAndRedirectRefusal", this::syncLoopbackWebDavAndRedirectRefusal);
            attempt("syncConcurrentEditAndCancel", this::syncConcurrentEditAndCancel);
            attempt("syncDisconnectForgetAndCredentialBinding", this::syncDisconnectForgetAndCredentialBinding);
            attempt("syncFlowInteroperabilityAndMetadata", this::syncFlowInteroperabilityAndMetadata);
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

    private void versionAndElevenFormats() {
        require("2.0.0".equals(ExReader2Core.version()), "client core version must be 2.0.0");
        List<ExReader2Core.Spec> formats = ExReader2Core.supportedFormats();
        require(formats.size() == 11, "expected eleven formats, got " + formats.size());
        boolean pdf = false, epub = false, cbz = false, txt = false, ppt = false, pptx = false;
        boolean htmlAliases = false, fb2Aliases = false, mobiAliases = false;
        for (ExReader2Core.Spec spec : formats) {
            require(spec.id != null && !spec.id.isEmpty(), "format id");
            require(spec.sdkCode >= 1 && spec.sdkCode <= 11, "format sdkCode");
            boolean large = spec.id.equals("pdf") || spec.id.equals("cbz");
            require(spec.maxBytes == (large ? 128L : 32L) << 20, "format limit " + spec.id);
            if (spec.id.equals("pdf")) {
                pdf = spec.fixed && spec.searchable && !spec.pageTheme;
            } else if (spec.id.equals("epub")) {
                epub = !spec.fixed && spec.searchable && spec.pageTheme;
            } else if (spec.id.equals("cbz")) {
                cbz = spec.fixed && !spec.searchable && !spec.pageTheme;
            } else if (spec.id.equals("txt")) {
                txt = !spec.fixed && spec.searchable && spec.pageTheme;
            } else if (spec.id.equals("ppt")) {
                ppt = spec.sdkCode == 10 && spec.fixed && !spec.searchable && !spec.pageTheme;
            } else if (spec.id.equals("pptx")) {
                pptx = spec.sdkCode == 11 && spec.fixed && !spec.searchable && !spec.pageTheme;
            } else if (spec.id.equals("html")) {
                htmlAliases = spec.extensions.contains("htm") && spec.extensions.contains("xhtml");
            } else if (spec.id.equals("fb2")) {
                fb2Aliases = spec.extensions.contains("fbz") && !spec.extensions.contains("zip");
            } else if (spec.id.equals("mobi")) {
                mobiAliases = spec.extensions.contains("prc") && spec.extensions.contains("azw")
                        && spec.extensions.contains("azw3") && spec.extensions.contains("kf8");
            }
        }
        require(pdf && epub && cbz && txt && ppt && pptx, "format capability flags");
        require(htmlAliases && fb2Aliases && mobiAliases, "format alias coverage");
    }

    private void formatDetection() {
        require("pdf".equals(ExReader2Core.detectFormat("Guide.PDF", "", new byte[0])),
                "extension detection");
        require("ppt".equals(ExReader2Core.detectFormat("Deck.PPT", "", new byte[0])),
                "ppt extension detection");
        require("pptx".equals(ExReader2Core.detectFormat("Deck.PPTX", "", new byte[0])),
                "pptx extension detection");
        require("html".equals(ExReader2Core.detectFormat("page.htm", "", new byte[0])),
                "htm alias detection");
        require("html".equals(ExReader2Core.detectFormat("page.xhtml", "", new byte[0])),
                "xhtml alias detection");
        require("fb2".equals(ExReader2Core.detectFormat("novel.fbz", "", new byte[0])),
                "fbz alias detection");
        require("mobi".equals(ExReader2Core.detectFormat("book.prc", "", new byte[0])),
                "prc alias detection");
        require("mobi".equals(ExReader2Core.detectFormat("book.azw", "", new byte[0])),
                "azw alias detection");
        require("mobi".equals(ExReader2Core.detectFormat("book.azw3", "", new byte[0])),
                "azw3 alias detection");
        require("mobi".equals(ExReader2Core.detectFormat("book.kf8", "", new byte[0])),
                "kf8 alias detection");
        require("".equals(ExReader2Core.detectFormat("archive.zip", "application/zip", new byte[0])),
                "raw zip rejected");
        require("epub".equals(ExReader2Core.detectFormat("book.bin",
                "application/epub+zip", new byte[0])), "mime detection");
        require("ppt".equals(ExReader2Core.detectFormat("deck.bin",
                "application/vnd.ms-powerpoint", new byte[0])), "ppt mime detection");
        require("pptx".equals(ExReader2Core.detectFormat("deck.bin",
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                new byte[0])), "pptx mime detection");
        byte[] pdf = {'%', 'P', 'D', 'F', '-', '1', '.', '7'};
        require("pdf".equals(ExReader2Core.detectFormat("unknown.bin",
                "application/octet-stream", pdf)), "pdf magic detection");
        byte[] rawOle2 = {(byte) 0xd0, (byte) 0xcf, 0x11, (byte) 0xe0,
                (byte) 0xa1, (byte) 0xb1, 0x1a, (byte) 0xe1, 0, 0, 0, 0};
        require("".equals(ExReader2Core.detectFormat("unknown.bin",
                "application/octet-stream", rawOle2)), "ambiguous ole2 rejected");
        byte[] rawZip = {'P', 'K', 3, 4, 0, 0, 0, 0, 'a', '.', 't', 'x', 't'};
        require("".equals(ExReader2Core.detectFormat("unknown.bin",
                "application/octet-stream", rawZip)), "raw zip magic rejected");
        byte[] html = "<!DOCTYPE html><html></html>".getBytes(StandardCharsets.UTF_8);
        require("html".equals(ExReader2Core.detectFormat("unknown.bin", "", html)),
                "html magic detection");
        require("".equals(ExReader2Core.detectFormat("mystery.xyz",
                "application/octet-stream", new byte[0])), "unknown stays unknown");
    }

    private void importFormatContracts() {
        org.exreader.importentry.ImportFormat[] values =
                org.exreader.importentry.ImportFormat.values();
        require(values.length == 11, "expected 11 ImportFormat entries, got " + values.length);
        require(org.exreader.importentry.ImportFormat.PPT.exrCode() == NativeLibrary.FORMAT_PPT,
                "PPT exrCode must equal 10");
        require(org.exreader.importentry.ImportFormat.PPTX.exrCode() == NativeLibrary.FORMAT_PPTX,
                "PPTX exrCode must equal 11");
        require(org.exreader.importentry.ImportFormat.PPT.limitBytes() == 32L << 20,
                "PPT 32 MiB ceiling");
        require(org.exreader.importentry.ImportFormat.PPTX.limitBytes() == 32L << 20,
                "PPTX 32 MiB ceiling");
    }

    private static byte[] readAllBytes(File file) throws Exception {
        ByteArrayOutputStream out = new ByteArrayOutputStream((int) Math.max(1024, file.length()));
        try (InputStream in = new java.io.FileInputStream(file)) {
            byte[] buf = new byte[65536];
            int n;
            while ((n = in.read(buf)) > 0) out.write(buf, 0, n);
        }
        return out.toByteArray();
    }

    private static boolean hasNonBlankPixels(android.graphics.Bitmap bitmap) {
        int w = bitmap.getWidth(), h = bitmap.getHeight();
        if (w <= 0 || h <= 0) return false;
        int first = bitmap.getPixel(0, 0);
        int nonWhite = 0, stepX = Math.max(1, w / 40), stepY = Math.max(1, h / 40);
        for (int y = 0; y < h; y += stepY) {
            for (int x = 0; x < w; x += stepX) {
                int p = bitmap.getPixel(x, y);
                if (p != first && ((p & 0x00ffffff) != 0x00ffffff)) nonWhite++;
            }
        }
        return nonWhite >= 3;
    }

    private void pptAndPptxNativeRoundTrip() throws Exception {
        File dir = newDirectory("ppt-native");
        File dbFile = new File(dir, "library.db");
        File pptFile = new File(context.getFilesDir(), "EXReader-Slides.ppt");
        File pptxFile = new File(context.getFilesDir(), "EXReader-Deck.pptx");
        require(pptFile.isFile() && pptFile.length() > 0,
                "missing device fixture " + pptFile.getAbsolutePath());
        require(pptxFile.isFile() && pptxFile.length() > 0,
                "missing device fixture " + pptxFile.getAbsolutePath());
        HostTask task = new HostTask(() -> false);
        byte[] pptBytes = readAllBytes(pptFile);
        byte[] pptxBytes = readAllBytes(pptxFile);
        byte[] fontBytes;
        try (InputStream fin = context.getAssets().open("Reader.otf")) {
            ByteArrayOutputStream fout = new ByteArrayOutputStream();
            byte[] buf = new byte[65536];
            int n;
            while ((n = fin.read(buf)) > 0) fout.write(buf, 0, n);
            fontBytes = fout.toByteArray();
        }
        require(fontBytes.length > 0, "Reader.otf asset missing for PPT rendering");

        // Verify NativeFixed rejects corrupt/truncated/invalid format inputs.
        requireThrows(() -> {
            try (NativeFixed bad = new NativeFixed(NativeLibrary.FORMAT_PPT,
                    "not a ppt".getBytes(StandardCharsets.UTF_8), fontBytes, task)) { }
        }, "invalid PPT must be rejected");
        requireThrows(() -> {
            try (NativeFixed bad = new NativeFixed(NativeLibrary.FORMAT_PPTX,
                    "PK\u0003\u0004invalid".getBytes(StandardCharsets.UTF_8), fontBytes, task)) { }
        }, "invalid PPTX must be rejected");
        requireThrows(() -> {
            try (NativeFixed bad = new NativeFixed(NativeLibrary.FORMAT_PDF,
                    pptBytes, fontBytes, task)) { }
        }, "non-PowerPoint format code must be rejected");

        // Verify NativeFixed renders real non-blank slides for both PPT and PPTX.
        try (NativeFixed ppt = new NativeFixed(NativeLibrary.FORMAT_PPT, pptBytes, fontBytes, task)) {
            require(ppt.count() >= 2, "PPT fixture must have >= 2 slides, got " + ppt.count());
            android.graphics.Bitmap b0 = ppt.render(0, 1.0, task).bitmap();
            android.graphics.Bitmap b1 = ppt.render(1, 1.0, task).bitmap();
            try {
                require(hasNonBlankPixels(b0), "PPT slide 1 render must be non-blank");
                require(hasNonBlankPixels(b1), "PPT slide 2 render must be non-blank");
            } finally {
                b0.recycle();
                b1.recycle();
            }
        }
        try (NativeFixed pptx = new NativeFixed(NativeLibrary.FORMAT_PPTX, pptxBytes, fontBytes, task)) {
            require(pptx.count() >= 2, "PPTX fixture must have >= 2 slides, got " + pptx.count());
            android.graphics.Bitmap b0 = pptx.render(0, 1.0, task).bitmap();
            android.graphics.Bitmap b1 = pptx.render(1, 1.0, task).bitmap();
            try {
                require(hasNonBlankPixels(b0), "PPTX slide 1 render must be non-blank");
                require(hasNonBlankPixels(b1), "PPTX slide 2 render must be non-blank");
            } finally {
                b0.recycle();
                b1.recycle();
            }
        }

        // Verify NativeLibrary import, fixed flag, progress persistence and reopen.
        long pptId, pptxId;
        try (NativeLibrary lib = new NativeLibrary(dbFile.getAbsolutePath())) {
            NativeLibrary.ImportResult r1 = lib.importFile(
                    pptFile.getAbsolutePath(), NativeLibrary.FORMAT_PPT, "Slides");
            NativeLibrary.ImportResult r2 = lib.importFile(
                    pptxFile.getAbsolutePath(), NativeLibrary.FORMAT_PPTX, "Deck");
            pptId = r1.id;
            pptxId = r2.id;
            require(r1.created && r2.created && pptId > 0 && pptxId > 0, "PPT/PPTX imported");
            lib.setPosition(pptId, 1);
            lib.setPosition(pptxId, 1);
        }
        try (NativeLibrary reopened = new NativeLibrary(dbFile.getAbsolutePath())) {
            boolean foundPpt = false, foundPptx = false;
            for (NativeLibrary.Book b : reopened.books()) {
                if (b.id == pptId) {
                    foundPpt = b.format == NativeLibrary.FORMAT_PPT && b.fixed() && b.position == 1;
                } else if (b.id == pptxId) {
                    foundPptx = b.format == NativeLibrary.FORMAT_PPTX && b.fixed() && b.position == 1;
                }
            }
            require(foundPpt && foundPptx, "PPT/PPTX fixed flag and page 2 persisted");
        }
    }

    private void verifiedLargeIdentity() throws Exception {
        File staged = new File(context.getFilesDir(), "EXReader-Panels.cbz");
        File dir = newDirectory("cache-identity");
        HostTask task = new HostTask(() -> false);
        String digest = BookStore.syncFileHash(staged, task);
        int format = NativeLibrary.FORMAT_CBZ;
        try (BookStore store = new BookStore(context, new File(dir, "books.db"))) {
            NativeLibrary db = store.nativeLibrary();
            long id = NativeLarge.importFile(db, staged.getAbsolutePath(), format, "Panels", task).id;
            JSONObject data = new JSONObject().put("key", "cbz:" + digest).put("sha256", digest)
                    .put("bytes", staged.length()).put("format", "cbz").put("sdkId", id);
            ExReader2Core.Book good = new ExReader2Core.Book(data);
            require(store.verifyLarge(good, task).book.id == id, "SDK identity");
            require(store.verifyLarge(good, task).sha256.equals(digest), "warm identity");
            String wrong = (digest.startsWith("0") ? "1" : "0") + digest.substring(1);
            ExReader2Core.Book stale = new ExReader2Core.Book(data.put("sha256", wrong)
                    .put("key", "cbz:" + wrong));
            requireThrows(() -> store.verifyLarge(stale, task), "same-length digest mismatch");
            ExReader2Core.Book badFormat = new ExReader2Core.Book(data.put("sha256", digest)
                    .put("key", "pdf:" + digest).put("format", "pdf"));
            requireThrows(() -> store.verifyLarge(badFormat, task), "wrong format");
            require(store.verifyLarge(good, task).book.id == id, "identity after rejected mapping");
            db.deleteBook(id);
            requireThrows(() -> store.verifyLarge(good, task), "deleted SDK source");
        }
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

    private static void requireThrows(Check action, String message) {
        try {
            action.run();
        } catch (Throwable expected) {
            return;
        }
        throw new AssertionError(message);
    }

    private void syncUrlValidationAndRedaction() {
        require("https://dav.example.com/exr/".equals(
                ExReader2Core.syncValidateUrl("https://dav.example.com/exr", false)),
                "valid https normalized with trailing slash");
        requireThrows(() -> ExReader2Core.syncValidateUrl("http://dav.example.com/exr/", false),
                "remote http must be rejected");
        requireThrows(() -> ExReader2Core.syncValidateUrl("http://127.0.0.1:8080/dav/", false),
                "loopback http must be rejected when flag false");
        require("http://127.0.0.1:8080/dav/".equals(
                ExReader2Core.syncValidateUrl("http://127.0.0.1:8080/dav", true)),
                "loopback http allowed strictly when debug flag true");
        requireThrows(() -> ExReader2Core.syncValidateUrl("http://dav.example.com/dav/", true),
                "remote http still rejected even when loopback flag true");
        requireThrows(() -> ExReader2Core.syncValidateUrl("https://user:pass@dav.example.com/dav/", false),
                "embedded credentials must be rejected");
        requireThrows(() -> ExReader2Core.syncValidateUrl("https://dav.example.com/dav/?a=1", false),
                "query string must be rejected");
        requireThrows(() -> ExReader2Core.syncValidateUrl("https://dav.example.com/dav/../x/", false),
                "dot-dot path must be rejected");
        String redacted = ExReader2Core.syncRedactUrl("https://alice:topsecret@dav.example.com/dav/");
        require(!redacted.contains("topsecret") && !redacted.contains("alice"),
                "redacted url must not leak credentials");
    }

    private void syncTwoProfilesFolderRoundTripAndTombstones() throws Exception {
        File dirA = newDirectory("sync-prof-a");
        File dirB = newDirectory("sync-prof-b");
        File shared = newDirectory("sync-shared");
        String key = "pdf:" + SHA1;
        String noteId1, dupId1, dupId2;
        try (ExReader2Core a = new ExReader2Core(dirA);
             ExReader2Core b = new ExReader2Core(dirB)) {
            a.syncConfigure(true, ExReader2Core.SYNC_BACKEND_FOLDER, shared.getAbsolutePath(),
                    "", "", false, false);
            b.syncConfigure(true, ExReader2Core.SYNC_BACKEND_FOLDER, shared.getAbsolutePath(),
                    "", "", false, false);
            require(a.upsertBook(SHA1, "Initial A", "Auth A", "pdf", 1024, 1, 1000), "upsert A");
            require(a.updateBookMeta(key, "Edited Title", "Edited Author"), "edit meta A");
            require(a.setFavorite(key, true), "favorite A");
            require(a.updateProgress(key, 3, 10, 400, false, 2000), "progress A");
            a.addAnnotation(key, ExReader2Core.KIND_BOOKMARK, 0, 2, 0, 0, "", "", 0, 2100);
            noteId1 = a.addAnnotation(key, ExReader2Core.KIND_HIGHLIGHT, 1, 3, 10, 20,
                    "Unique quote", "Note on A", 0, 2200);
            // Duplicate quote anchors with distinct IDs must both survive sync.
            dupId1 = a.addAnnotation(key, ExReader2Core.KIND_HIGHLIGHT, 0, 4, 5, 15,
                    "Same quote", "First anchor", 0, 2300);
            dupId2 = a.addAnnotation(key, ExReader2Core.KIND_HIGHLIGHT, 2, 4, 5, 15,
                    "Same quote", "Second anchor", 0, 2400);
            a.addAnnotation(key, ExReader2Core.KIND_PAGE_NOTE, 0, 5, 0, 0,
                    "", "Page note A", 0, 2500);

            String exported = a.syncExportSnapshot(2600);
            require(!exported.contains(dirA.getAbsolutePath()) && !exported.contains("sync-prof-a"),
                    "snapshot must never leak private local paths");
            require(!exported.contains(shared.getAbsolutePath()),
                    "snapshot must never leak sync folder path");

            // Profile B has a fresh unedited import of the same SHA-256 book.
            require(b.upsertBook(SHA1, "Raw Filename", "", "pdf", 1024, 9, 2700), "upsert B");

            ExReader2Core.SyncReport repA = a.syncRunFolder(shared.getAbsolutePath(), 3000);
            require(repA.ok, "sync A push ok: " + repA.error);
            ExReader2Core.SyncReport repB = b.syncRunFolder(shared.getAbsolutePath(), 3100);
            require(repB.ok, "sync B pull ok: " + repB.error);

            ExReader2Core.Book bookB = b.snapshot().books.get(key);
            require(bookB != null && bookB.title.equals("Edited Title")
                    && bookB.author.equals("Edited Author") && bookB.favorite,
                    "unedited import on B must not clobber A's edited metadata");
            require(bookB.page == 3 && bookB.totalPages == 10, "fixed reading progress synced");
            List<ExReader2Core.Annotation> annsB = b.snapshot().annotationsFor(key);
            require(annsB.size() == 5, "expected bookmark + 3 highlights + page note, got " + annsB.size());

            // Delete highlight & bookmark on A -> tombstone propagates to B and persists reopen.
            require(a.removeAnnotation(noteId1), "remove note A");
            for (ExReader2Core.Annotation ann : a.snapshot().annotationsFor(key)) {
                if (ann.kind == ExReader2Core.KIND_BOOKMARK) a.removeAnnotation(ann.id);
            }
            require(a.syncRunFolder(shared.getAbsolutePath(), 4000).ok, "sync A tombstone");
            require(b.syncRunFolder(shared.getAbsolutePath(), 4100).ok, "sync B receive tombstone");
        }
        try (ExReader2Core reopenedB = new ExReader2Core(dirB)) {
            List<ExReader2Core.Annotation> after = reopenedB.snapshot().annotationsFor(key);
            boolean hasDeleted = false, hasBookmark = false, hasDup1 = false, hasDup2 = false;
            for (ExReader2Core.Annotation ann : after) {
                if (ann.id.equals(noteId1)) hasDeleted = true;
                if (ann.kind == ExReader2Core.KIND_BOOKMARK) hasBookmark = true;
                if (ann.id.equals(dupId1)) hasDup1 = true;
                if (ann.id.equals(dupId2)) hasDup2 = true;
            }
            require(!hasDeleted && !hasBookmark, "tombstones must persist across reopen");
            require(hasDup1 && hasDup2, "duplicate quote anchors must both survive reopen");
        }
    }

    private void syncConflictsHistoryOptOutAndRedaction() throws Exception {
        File dirA = newDirectory("sync-conf-a");
        File dirB = newDirectory("sync-conf-b");
        File shared = newDirectory("sync-conf-shared");
        String key = "pdf:" + SHA2;
        String noteId;
        try (ExReader2Core a = new ExReader2Core(dirA);
             ExReader2Core b = new ExReader2Core(dirB)) {
            a.syncConfigure(true, ExReader2Core.SYNC_BACKEND_FOLDER, shared.getAbsolutePath(),
                    "", "", false, false);
            b.syncConfigure(true, ExReader2Core.SYNC_BACKEND_FOLDER, shared.getAbsolutePath(),
                    "", "", false, false);
            a.upsertBook(SHA2, "Conflict Book", "Auth", "pdf", 512, 1, 1000);
            b.upsertBook(SHA2, "Conflict Book", "Auth", "pdf", 512, 2, 1000);
            noteId = a.addAnnotation(key, ExReader2Core.KIND_HIGHLIGHT, 0, 1, 0, 10,
                    "SENSITIVE_RESTRICTED_QUOTE", "Original note", 0, 1100);
            require(a.syncRunFolder(shared.getAbsolutePath(), 1200).ok, "seed A");
            require(b.syncRunFolder(shared.getAbsolutePath(), 1300).ok, "seed B");

            // Divergent edits on A and B -> conflict retains loser text.
            require(a.updateAnnotation(noteId, 1, "Note from A", 2000), "edit A");
            require(b.updateAnnotation(noteId, 3, "Note from B", 2500), "edit B");
            // Redact quote on A -> sticky one-way redaction strips quote from wire.
            require(a.setAnnotationRedacted(noteId, true), "redact A");
            require(a.isAnnotationRedacted(noteId), "redacted flag true");
            require(!a.setAnnotationRedacted(noteId, false), "redaction must be one-way sticky");
            String snapA = a.syncExportSnapshot(2600);
            require(!snapA.contains("SENSITIVE_RESTRICTED_QUOTE"),
                    "redacted quote must never be exported");

            require(a.syncRunFolder(shared.getAbsolutePath(), 3000).ok, "push A");
            ExReader2Core.SyncReport repB = b.syncRunFolder(shared.getAbsolutePath(), 3100);
            require(repB.ok && repB.conflictsKept >= 1,
                    "conflict must be recorded and kept");
            ExReader2Core.SyncStatus stB = b.syncStatus();
            require(!stB.conflicts.isEmpty(), "conflict list populated");
            boolean loserRetained = false;
            for (ExReader2Core.SyncConflict c : stB.conflicts) {
                if ("Note from A".equals(c.loserText) || "Note from B".equals(c.loserText)) {
                    loserRetained = true;
                }
            }
            require(loserRetained, "conflict record must preserve loser note text");
            String snapB = b.syncExportSnapshot(3200);
            require(!snapB.contains("SENSITIVE_RESTRICTED_QUOTE"),
                    "sticky redaction must propagate to B and strip quote");

            // History opt-out: disable saveHistory on B -> progress & bookmarks must not sync.
            ExReader2Core.Settings noHist = b.snapshot().settings.copy();
            noHist.saveHistory = false;
            b.setSettings(noHist);
            a.updateProgress(key, 7, 10, 800, false, 4000);
            a.addAnnotation(key, ExReader2Core.KIND_BOOKMARK, 0, 7, 0, 0, "", "", 0, 4000);
            require(a.syncRunFolder(shared.getAbsolutePath(), 4100).ok, "push A prog");
            require(b.syncRunFolder(shared.getAbsolutePath(), 4200).ok, "pull B no history");
            require(b.snapshot().books.get(key).page != 7,
                    "saveHistory=false must not apply remote reading progress");
        }
        try (ExReader2Core reopenedB = new ExReader2Core(dirB)) {
            require(!reopenedB.syncStatus().conflicts.isEmpty(),
                    "conflict records must persist across reopen");
        }
    }

    private void syncWindowsFixturePreservationAndOfflineImport() throws Exception {
        File dir = newDirectory("sync-win-fixture");
        String remoteDevice = "11223344556677889900aabbccddeeff";
        String key = "pdf:" + SHA1;
        String winJson = "{"
                + "\"schema\":2,"
                + "\"deviceId\":\"" + remoteDevice + "\","
                + "\"updatedAt\":5000,"
                + "\"seq\":9,"
                + "\"books\":{"
                + "\"sha256:" + SHA1 + "\":{"
                + "\"reading\":{"
                + "\"isFlow\":false,\"page\":2,\"pages\":12,\"rotation\":1,"
                + "\"fraction\":0.375,\"ratio\":1.25,\"pan\":0.625,\"zoom\":2,"
                + "\"flowPart\":3,\"flowOffset\":420,\"updatedAt\":5000,"
                + "\"deviceId\":\"" + remoteDevice + "\","
                + "\"fixedMarks\":[{\"page\":2,\"deleted\":false,\"updatedAt\":5000,\"deviceId\":\"" + remoteDevice + "\"}],"
                + "\"flowMarks\":[{\"part\":3,\"offset\":420,\"label\":\"Ch 3\",\"deleted\":false,\"updatedAt\":5000,\"deviceId\":\"" + remoteDevice + "\"}]"
                + "},"
                + "\"meta\":{"
                + "\"title\":\"Win Title\",\"author\":\"Win Author\",\"series\":\"Classic\",\"seriesIndex\":2,"
                + "\"tags\":[\"history\",\"favorites\"],\"favorite\":true,\"metaEdited\":true,"
                + "\"updatedAt\":5000,\"deviceId\":\"" + remoteDevice + "\""
                + "},"
                + "\"notes\":["
                + "{\"id\":\"win-note-1\",\"revision\":3,\"createdAt\":4000,\"updatedAt\":5000,"
                + "\"deviceId\":\"" + remoteDevice + "\",\"deleted\":false,\"kind\":\"highlight\","
                + "\"color\":\"blue\",\"isFlow\":false,\"quoteRedacted\":false,"
                + "\"page\":2,\"endPage\":2,\"pageLabel\":\"iii\",\"chapter\":\"Intro\","
                + "\"part\":-1,\"byteStart\":0,\"byteEnd\":0,\"charStart\":10,\"charEnd\":25,"
                + "\"spans\":[{\"page\":2,\"part\":-1,\"byteStart\":0,\"byteEnd\":0,\"charStart\":10,\"charEnd\":25,"
                + "\"rects\":[[0.1,0.2,0.5,0.25]]}],"
                + "\"quote\":\"Win quote\",\"note\":\"Win note\",\"prefix\":\"before \",\"suffix\":\" after\"}"
                + "]"
                + "}}}";

        try (ExReader2Core core = new ExReader2Core(dir)) {
            core.upsertBook(SHA1, "Local PDF", "", "pdf", 2048, 1, 1000);
            // Reject invalid JSON / wrong schema cleanly without crashing.
            ExReader2Core.SyncReport badJson = core.syncImportSnapshot("{not json", 5100);
            require(!badJson.ok && !badJson.error.isEmpty(), "bad snapshot json rejected");
            ExReader2Core.SyncReport badSchema = core.syncImportSnapshot(
                    "{\"schema\":99,\"deviceId\":\"" + remoteDevice + "\",\"books\":{}}", 5100);
            require(!badSchema.ok, "unsupported schema rejected");

            ExReader2Core.SyncReport ok = core.syncImportSnapshot(winJson, 6000);
            require(ok.ok, "windows fixture import ok: " + ok.error);
            ExReader2Core.Book b = core.snapshot().books.get(key);
            require(b != null && b.title.equals("Win Title") && b.favorite && b.page == 2,
                    "windows meta and fixed progress applied");
            require("Classic".equals(b.series) && b.seriesIndex == 2 && b.tags.size() == 2
                    && b.metaEdited, "windows series/index/tags applied into DataStore");
            require(b.rotation == 1 && b.zoomMode == 2
                    && Math.abs(b.fraction - 0.375f) < 0.001f
                    && Math.abs(b.ratio - 1.25f) < 0.001f
                    && Math.abs(b.pan - 0.625f) < 0.001f,
                    "windows fixed view fields applied into DataStore");
            List<ExReader2Core.Annotation> importedAnns = core.snapshot().annotationsFor(key);
            require(importedAnns.size() >= 2,
                    "windows highlight and fixed bookmark imported");
            ExReader2Core.Annotation winAnn = null;
            for (ExReader2Core.Annotation a : importedAnns) {
                if ("win-note-1".equals(a.id)) winAnn = a;
            }
            require(winAnn != null && "iii".equals(winAnn.pageLabel)
                    && "Intro".equals(winAnn.chapter)
                    && "before ".equals(winAnn.prefix)
                    && " after".equals(winAnn.suffix)
                    && winAnn.spanCount == 1,
                    "windows note spans/context applied into DataStore");

            // Edit note text on Android and export back -> all Windows-only fields preserved!
            require(core.updateAnnotation("win-note-1", 4, "Edited on Android", 7000),
                    "edit imported win note");
            String outJson = core.syncExportSnapshot(7100);
            JSONObject out = new JSONObject(outJson);
            JSONObject bookOut = out.getJSONObject("books").getJSONObject("sha256:" + SHA1);
            JSONObject reading = bookOut.getJSONObject("reading");
            require(reading.getInt("rotation") == 1 && reading.getInt("zoom") == 2
                    && reading.getInt("flowPart") == 3 && reading.getInt("flowOffset") == 420
                    && Math.abs(reading.getDouble("fraction") - 0.375) < 0.001,
                    "windows reading view & flow fields preserved");
            JSONArray flowMarks = reading.getJSONArray("flowMarks");
            require(flowMarks.length() == 1 && flowMarks.getJSONObject(0).getInt("part") == 3
                    && flowMarks.getJSONObject(0).getInt("offset") == 420,
                    "windows flowMarks preserved");
            JSONObject meta = bookOut.getJSONObject("meta");
            require("Classic".equals(meta.getString("series"))
                    && meta.getInt("seriesIndex") == 2
                    && meta.getJSONArray("tags").length() == 2,
                    "windows series and tags preserved");
            JSONArray notes = bookOut.getJSONArray("notes");
            JSONObject note = null;
            for (int i = 0; i < notes.length(); i++) {
                JSONObject cand = notes.getJSONObject(i);
                if ("win-note-1".equals(cand.optString("id"))) note = cand;
            }
            require(note != null && "Edited on Android".equals(note.getString("note"))
                    && "purple".equals(note.getString("color"))
                    && "iii".equals(note.getString("pageLabel"))
                    && "Intro".equals(note.getString("chapter"))
                    && "before ".equals(note.getString("prefix"))
                    && " after".equals(note.getString("suffix"))
                    && note.getJSONArray("spans").length() == 1,
                    "windows note spans/context preserved across Android edit");
        }
    }

    private void syncFlowInteroperabilityAndMetadata() throws Exception {
        File dirA = newDirectory("sync-flow-a");
        File dirB = newDirectory("sync-flow-b");
        File shared = newDirectory("sync-flow-shared");
        String key = "epub:" + SHA2;
        String dup1Id, dup2Id, bmId;
        try (ExReader2Core a = new ExReader2Core(dirA);
             ExReader2Core b = new ExReader2Core(dirB)) {
            a.syncConfigure(true, ExReader2Core.SYNC_BACKEND_FOLDER, shared.getAbsolutePath(),
                    "", "", false, false);
            b.syncConfigure(true, ExReader2Core.SYNC_BACKEND_FOLDER, shared.getAbsolutePath(),
                    "", "", false, false);
            a.upsertBook(SHA2, "Story EPUB", "Author E", "epub", 4096, 1, 1000);
            b.upsertBook(SHA2, "Raw EPUB", "", "epub", 4096, 2, 1000);
            require(a.updateBookDetails(key, "Story EPUB", "Author E", "Tales", 2,
                    new String[]{"fiction", "sync"}, true, 1500), "updateBookDetails A");
            require(a.updateFlowProgress(key, 2, 512, 6, 300, false, 1600), "updateFlowProgress A");
            bmId = a.addAnnotationEx(key, ExReader2Core.KIND_BOOKMARK, 0, 6, 6, 512, 512,
                    true, false, 2, 512, 512, 0, 0, "", "Chapter 2", "", "", "", "Chapter 2",
                    0, 1700);
            dup1Id = a.addAnnotationEx(key, ExReader2Core.KIND_HIGHLIGHT, 0, 6, 6, 100, 120,
                    true, false, 2, 100, 120, 0, 0, "", "Chapter 2", "First ", " end.",
                    "Repeat phrase", "First note", 0, 1800);
            dup2Id = a.addAnnotationEx(key, ExReader2Core.KIND_HIGHLIGHT, 2, 7, 7, 300, 320,
                    true, false, 2, 300, 320, 0, 0, "", "Chapter 2", "Second ", " tail.",
                    "Repeat phrase", "Second note", 0, 1900);

            require(a.syncRunFolder(shared.getAbsolutePath(), 2000).ok, "flow sync A push");
            require(b.syncRunFolder(shared.getAbsolutePath(), 2100).ok, "flow sync B pull");
        }
        try (ExReader2Core reopenedB = new ExReader2Core(dirB)) {
            ExReader2Core.Book b = reopenedB.snapshot().books.get(key);
            require(b != null && b.isFlow && b.flowPart == 2 && b.flowOffset == 512,
                    "reopened B persisted synced flowPart/flowOffset");
            require("Tales".equals(b.series) && b.seriesIndex == 2 && b.tags.size() == 2,
                    "reopened B persisted synced series/tags");
            List<ExReader2Core.Annotation> list = reopenedB.snapshot().annotationsFor(key);
            boolean hasFlowBm = false, hasDup1 = false, hasDup2 = false;
            for (ExReader2Core.Annotation ann : list) {
                if (ann.isFlowBookmark() && ann.part == 2 && ann.effectiveFlowStart() == 512) {
                    hasFlowBm = true;
                }
                if (dup1Id.equals(ann.id) && "First".equals(ann.prefix.trim())
                        && ann.effectiveFlowStart() == 100) hasDup1 = true;
                if (dup2Id.equals(ann.id) && "Second".equals(ann.prefix.trim())
                        && ann.effectiveFlowStart() == 300) hasDup2 = true;
            }
            require(hasFlowBm && hasDup1 && hasDup2 && !bmId.isEmpty(),
                    "flow bookmark and duplicate quote anchors persisted across reopen");
        }
    }

    private static final class LoopbackDavFixture implements AutoCloseable {
        final ServerSocket server;
        final Map<String, String> snapshots = new ConcurrentHashMap<>();
        final AtomicBoolean forceRedirect = new AtomicBoolean(false);
        final AtomicBoolean forceXxe = new AtomicBoolean(false);
        final AtomicInteger authSeen = new AtomicInteger(0);
        final AtomicBoolean stop = new AtomicBoolean(false);
        final Thread thread;
        final String expectedAuth;

        LoopbackDavFixture(String expectedAuth) throws Exception {
            this.expectedAuth = expectedAuth;
            this.server = new ServerSocket(0, 16, InetAddress.getByName("127.0.0.1"));
            this.thread = new Thread(this::serve, "loopback-dav-fixture");
            this.thread.setDaemon(true);
            this.thread.start();
        }

        String rootUrl() {
            return "http://127.0.0.1:" + server.getLocalPort() + "/dav/";
        }

        private void serve() {
            while (!stop.get()) {
                try (Socket socket = server.accept()) {
                    socket.setSoTimeout(5000);
                    handle(socket);
                } catch (Throwable ignored) { }
            }
        }

        private void handle(Socket socket) throws Exception {
            InputStream in = socket.getInputStream();
            ByteArrayOutputStream headerBuf = new ByteArrayOutputStream();
            int matched = 0;
            byte[] one = new byte[1];
            while (in.read(one) == 1) {
                int c = one[0] & 0xFF;
                headerBuf.write(c);
                if (c == '\n' && matched == 3) break;
                if (c == '\r' && (matched == 0 || matched == 2)) matched++;
                else if (c == '\n' && matched == 1) matched = 2;
                else matched = 0;
                if (headerBuf.size() > 32768) return;
            }
            String headerText = new String(headerBuf.toByteArray(), StandardCharsets.US_ASCII);
            String[] lines = headerText.split("\r\n");
            if (lines.length == 0) return;
            String[] requestLine = lines[0].split(" ");
            if (requestLine.length < 2) return;
            String method = requestLine[0];
            String path = requestLine[1];
            int contentLength = 0;
            String auth = "";
            for (int i = 1; i < lines.length; i++) {
                String line = lines[i];
                int colon = line.indexOf(':');
                if (colon <= 0) continue;
                String name = line.substring(0, colon).trim().toLowerCase(java.util.Locale.ROOT);
                String val = line.substring(colon + 1).trim();
                if ("content-length".equals(name)) contentLength = Integer.parseInt(val);
                if ("authorization".equals(name)) auth = val;
            }
            byte[] body = new byte[Math.max(0, Math.min(contentLength, 8 * 1024 * 1024))];
            int off = 0;
            while (off < body.length) {
                int n = in.read(body, off, body.length - off);
                if (n < 0) break;
                off += n;
            }
            OutputStream out = socket.getOutputStream();
            if (forceRedirect.get()) {
                byte[] empty = new byte[0];
                writeResp(out, "302 Found", "text/plain", empty,
                        "Location: http://evil.invalid/leak\r\n");
                return;
            }
            if (expectedAuth != null && !expectedAuth.equals(auth)) {
                writeResp(out, "401 Unauthorized", "text/plain",
                        "Unauthorized".getBytes(StandardCharsets.UTF_8), "");
                return;
            }
            authSeen.incrementAndGet();
            if ("PROPFIND".equals(method)) {
                if (forceXxe.get()) {
                    String xxe = "<?xml version=\"1.0\"?><!DOCTYPE x [<!ENTITY e \"bad\">]>"
                            + "<D:multistatus xmlns:D=\"DAV:\"/>";
                    writeResp(out, "207 Multi-Status", "application/xml; charset=utf-8",
                            xxe.getBytes(StandardCharsets.UTF_8), "");
                    return;
                }
                StringBuilder xml = new StringBuilder(
                        "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV:\">");
                for (String dev : snapshots.keySet()) {
                    xml.append("<D:response><D:href>/dav/exreader-sync-v2/devices/")
                            .append(dev).append("/</D:href></D:response>");
                }
                xml.append("</D:multistatus>");
                writeResp(out, "207 Multi-Status", "application/xml; charset=utf-8",
                        xml.toString().getBytes(StandardCharsets.UTF_8), "");
            } else if ("MKCOL".equals(method)) {
                writeResp(out, "201 Created", "text/plain", new byte[0], "");
            } else if ("PUT".equals(method)) {
                String prefix = "/dav/exreader-sync-v2/devices/";
                String suffix = "/snapshot.json";
                if (path.startsWith(prefix) && path.endsWith(suffix)) {
                    String dev = path.substring(prefix.length(), path.length() - suffix.length());
                    snapshots.put(dev, new String(body, 0, off, StandardCharsets.UTF_8));
                    writeResp(out, "201 Created", "text/plain", new byte[0], "");
                } else {
                    writeResp(out, "404 Not Found", "text/plain", new byte[0], "");
                }
            } else if ("GET".equals(method)) {
                String prefix = "/dav/exreader-sync-v2/devices/";
                String suffix = "/snapshot.json";
                if (path.startsWith(prefix) && path.endsWith(suffix)) {
                    String dev = path.substring(prefix.length(), path.length() - suffix.length());
                    String data = snapshots.get(dev);
                    if (data != null) {
                        writeResp(out, "200 OK", "application/json; charset=utf-8",
                                data.getBytes(StandardCharsets.UTF_8), "");
                        return;
                    }
                }
                writeResp(out, "404 Not Found", "text/plain", new byte[0], "");
            } else {
                writeResp(out, "405 Method Not Allowed", "text/plain", new byte[0], "");
            }
        }

        private static void writeResp(OutputStream out, String status, String type,
                                      byte[] body, String extraHeaders) throws Exception {
            String head = "HTTP/1.1 " + status + "\r\nContent-Type: " + type
                    + "\r\nContent-Length: " + body.length + "\r\nConnection: close\r\n"
                    + extraHeaders + "\r\n";
            out.write(head.getBytes(StandardCharsets.US_ASCII));
            out.write(body);
            out.flush();
        }

        @Override public void close() {
            stop.set(true);
            try { server.close(); } catch (Throwable ignored) { }
        }
    }

    private void syncLoopbackWebDavAndRedirectRefusal() throws Exception {
        byte[] auth = V2SyncCredentials.buildBasicAuth("tester", "pw-123".toCharArray());
        String authStr = new String(auth, StandardCharsets.US_ASCII);
        File dirA = newDirectory("sync-dav-a");
        File dirB = newDirectory("sync-dav-b");
        String key = "epub:" + SHA1;
        try (LoopbackDavFixture server = new LoopbackDavFixture(authStr);
             ExReader2Core a = new ExReader2Core(dirA);
             ExReader2Core b = new ExReader2Core(dirB)) {
            String root = server.rootUrl();
            a.syncConfigure(true, ExReader2Core.SYNC_BACKEND_WEBDAV, "", root, "tester", false, true);
            b.syncConfigure(true, ExReader2Core.SYNC_BACKEND_WEBDAV, "", root, "tester", false, true);
            a.upsertBook(SHA1, "DAV Book", "DAV Author", "epub", 1000, 1, 1000);
            b.upsertBook(SHA1, "DAV Book", "DAV Author", "epub", 1000, 2, 1000);
            a.addAnnotation(key, ExReader2Core.KIND_HIGHLIGHT, 2, 0, 1, 5, "DAV quote", "DAV note", 0, 1100);

            // Production flag (allowLoopbackHttp=false) must refuse HTTP even for loopback.
            V2DavTransport trA = new V2DavTransport(root, auth, true);
            try {
                ExReader2Core.SyncReport denied = a.syncRunDav(root, "tester", trA, 1200, false);
                require(!denied.ok, "allowLoopbackHttp=false must reject loopback HTTP");
                ExReader2Core.SyncReport okA = a.syncRunDav(root, "tester", trA, 1300, true);
                require(okA.ok, "loopback WebDAV A push ok: " + okA.error);
            } finally {
                trA.clearCredentials();
            }
            V2DavTransport trB = new V2DavTransport(root, auth, true);
            try {
                ExReader2Core.SyncReport okB = b.syncRunDav(root, "tester", trB, 1400, true);
                require(okB.ok, "loopback WebDAV B pull ok: " + okB.error);
            } finally {
                trB.clearCredentials();
            }
            require(b.snapshot().annotationsFor(key).size() == 1
                    && "DAV note".equals(b.snapshot().annotationsFor(key).get(0).note),
                    "WebDAV loopback sync delivered note from A to B");
            require(server.authSeen.get() > 0, "Authorization header sent to validated root");

            // 302 redirect MUST be refused.
            server.forceRedirect.set(true);
            V2DavTransport trRedir = new V2DavTransport(root, auth, true);
            try {
                ExReader2Core.SyncReport redir = b.syncRunDav(root, "tester", trRedir, 1500, true);
                require(!redir.ok && redir.error.contains("重定向"),
                        "302 redirect must be refused: " + redir.error);
            } finally {
                trRedir.clearCredentials();
                server.forceRedirect.set(false);
            }

            // XXE / DTD multistatus XML MUST be rejected by C++ parser.
            server.forceXxe.set(true);
            V2DavTransport trXxe = new V2DavTransport(root, auth, true);
            try {
                ExReader2Core.SyncReport xxe = b.syncRunDav(root, "tester", trXxe, 1600, true);
                require(!xxe.ok, "DTD/XXE multistatus XML must be rejected");
            } finally {
                trXxe.clearCredentials();
                server.forceXxe.set(false);
            }
        } finally {
            Arrays.fill(auth, (byte) 0);
        }
    }

    private void syncConcurrentEditAndCancel() throws Exception {
        File dir = newDirectory("sync-concurrent");
        String key = "pdf:" + SHA1;
        String root = "https://dav.example.invalid/sync/";
        try (ExReader2Core core = new ExReader2Core(dir)) {
            core.syncConfigure(true, ExReader2Core.SYNC_BACKEND_WEBDAV, "", root, "u", false, false);
            core.upsertBook(SHA1, "Base", "Auth", "pdf", 500, 1, 1000);
            String noteId = core.addAnnotation(key, ExReader2Core.KIND_HIGHLIGHT, 0, 0, 1, 4,
                    "q", "Before sync", 0, 1000);
            // Concurrent edit happens while network call is in flight (holder->mutex unlocked).
            ExReader2Core.DavTransport concurrent = new ExReader2Core.DavTransport() {
                @Override public String propfind(String rootUrl) {
                    require(core.updateAnnotation(noteId, 4, "Concurrent local edit", 1500),
                            "concurrent edit must not deadlock");
                    return "";
                }
                @Override public String getSnapshot(String rootUrl, String deviceId) { return null; }
                @Override public void putSnapshot(String rootUrl, String deviceId, String json) { }
            };
            ExReader2Core.SyncReport ok = core.syncRunDav(root, "u", concurrent, 2000, false);
            require(ok.ok, "sync with concurrent edit ok: " + ok.error);
            require("Concurrent local edit".equals(core.snapshot().annotationsFor(key).get(0).note),
                    "concurrent local edit must be preserved");

            // Cancellation aborts cleanly without changing baseline sequence.
            long seqBefore = core.syncStatus().seq;
            ExReader2Core.DavTransport cancelling = new ExReader2Core.DavTransport() {
                @Override public String propfind(String rootUrl) {
                    core.syncCancel();
                    return "";
                }
                @Override public String getSnapshot(String rootUrl, String deviceId) { return null; }
                @Override public void putSnapshot(String rootUrl, String deviceId, String json) { }
            };
            ExReader2Core.SyncReport cancelled = core.syncRunDav(root, "u", cancelling, 2500, false);
            require(!cancelled.ok && cancelled.cancelled, "cancel must report cancelled");
            require(core.syncStatus().seq == seqBefore, "cancel must not advance sync seq");
        }
    }

    private void syncDisconnectForgetAndCredentialBinding() throws Exception {
        File dir = newDirectory("sync-forget");
        String key = "txt:" + SHA2;
        String root = "https://dav.example.com/books/";
        try (ExReader2Core core = new ExReader2Core(dir)) {
            core.upsertBook(SHA2, "Keep Me", "Author", "txt", 123, 1, 1000);
            core.addAnnotation(key, ExReader2Core.KIND_PAGE_NOTE, 0, 0, 0, 0, "", "Keep note", 0, 1100);
            ExReader2Core.SyncStatus configured = core.syncConfigure(
                    true, ExReader2Core.SYNC_BACKEND_WEBDAV, "", root, "alice", false, false);
            String accountA = configured.accountId;
            // Changing username or endpoint must rotate accountId.
            ExReader2Core.SyncStatus rotated = core.syncConfigure(
                    true, ExReader2Core.SYNC_BACKEND_WEBDAV, "", root, "bob", false, false);
            require(!accountA.equals(rotated.accountId),
                    "changing username must rotate bound accountId");

            V2SyncCredentials creds = new V2SyncCredentials(context);
            requireThrows(() -> V2SyncCredentials.buildBasicAuth("bad:user", "x".toCharArray()),
                    "username with colon rejected");
            byte[] secret = V2SyncCredentials.buildBasicAuth("bob", "secret".toCharArray());
            try {
                require(creds.save(rotated.accountId, root, "bob", secret, false) == 0,
                        "in-memory save ok");
                byte[] loaded = creds.load(rotated.accountId, root, "bob");
                require(Arrays.equals(secret, loaded), "memory secret loaded for matching binding");
                Arrays.fill(loaded, (byte) 0);
                requireThrows(() -> creds.load(rotated.accountId, root, "alice"),
                        "secret must not be returned for different username");
                requireThrows(() -> creds.load(rotated.accountId, "https://other.example.com/", "bob"),
                        "secret must not be returned for different endpoint");
                creds.forget(rotated.accountId);
            } finally {
                Arrays.fill(secret, (byte) 0);
            }

            ExReader2Core.SyncStatus after = core.syncDisconnect();
            require(!after.enabled && after.backend == ExReader2Core.SYNC_BACKEND_NONE
                    && after.webdavUrl.isEmpty() && after.username.isEmpty()
                    && !after.hasStoredCredential && after.seq == 0,
                    "disconnect must forget sync config and state");
            require(core.snapshot().books.containsKey(key)
                    && core.snapshot().annotationsFor(key).size() == 1,
                    "disconnect must preserve local books and annotations");
        }
    }
}
