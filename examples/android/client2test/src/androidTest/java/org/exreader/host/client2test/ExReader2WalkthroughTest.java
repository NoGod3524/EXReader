// SPDX-License-Identifier: MIT
package org.exreader.host.client2test;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertTrue;

import android.graphics.Rect;
import android.os.Build;
import android.os.Bundle;
import android.os.SystemClock;

import androidx.test.ext.junit.runners.AndroidJUnit4;
import androidx.test.platform.app.InstrumentationRegistry;
import androidx.test.uiautomator.By;
import androidx.test.uiautomator.UiDevice;
import androidx.test.uiautomator.UiObject2;
import androidx.test.uiautomator.Until;

import org.json.JSONArray;
import org.json.JSONObject;
import org.junit.Test;
import org.junit.runner.RunWith;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Date;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Black-box walkthrough of the installed production EXReader 2.0 Android client.
 * The test APK instruments itself so it can force-stop and restart the reader
 * process without dying, drives real system file pickers, real SDK rendering and
 * verifies private exports through {@code run-as} on the debug build.
 */
@RunWith(AndroidJUnit4.class)
public final class ExReader2WalkthroughTest {
    private static final String APP = "org.exreader.host";
    private static final String CLIENT = "org.exreader.host.client2test";
    private static final String PICKER = "com.android.documentsui";
    private static final String EXPORT_MD =
            "/data/user/0/org.exreader.host/files/client2/exports/annotations.md";
    private static final String EXPORT_JSON =
            "/data/user/0/org.exreader.host/files/client2/exports/annotations.json";
    private static final String ORIGINAL_DIR =
            "/data/user/0/org.exreader.host/files/client2/original-export";
    private static final String NOTE_TEXT = "UI 笔记 note";
    private static final String PAGE_NOTE_TEXT = "页面备注 page note";

    private interface Body {
        void run() throws Exception;
    }

    private UiDevice device;
    private android.content.Context context;
    private File evidenceDir, shotDir;
    private int shotSequence;
    private long startedAt;
    private Bundle args;
    private final List<JSONObject> cases = new ArrayList<>();
    private final List<String> screenshots = new ArrayList<>();
    private final Map<String, String> titles = new LinkedHashMap<>();
    private String currentCase = "setup";
    private Throwable lastFailure;

    @Test public void walkthrough() throws Throwable {
        device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation());
        context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        args = InstrumentationRegistry.getArguments();
        evidenceDir = new File(context.getExternalFilesDir(null), "client2-evidence");
        shotDir = new File(evidenceDir, "shots");
        assertTrue("cannot create evidence folder", evidenceDir.isDirectory() || evidenceDir.mkdirs());
        assertTrue("cannot create screenshot folder", shotDir.isDirectory() || shotDir.mkdirs());
        File[] oldShots = shotDir.listFiles();
        if (oldShots != null) for (File old : oldShots) if (old.isFile()) old.delete();
        startedAt = System.currentTimeMillis();
        device.executeShellCommand("am force-stop " + APP);
        device.executeShellCommand("pm clear " + APP);
        device.executeShellCommand("settings put global window_animation_scale 0");
        device.executeShellCommand("settings put global transition_animation_scale 0");
        device.executeShellCommand("settings put global animator_duration_scale 0");
        device.setOrientationNatural();
        device.waitForIdle();
        try {
            step("cold_start_and_empty_shelf", () -> {
                launch();
                assertNotNull("brand missing", waitText("EXReader", 10000));
                assertNotNull("2.0 badge missing", waitText("2.0", 5000));
                assertNotNull("empty state missing", waitId("ex2_empty_state", 5000));
                assertNotNull("import button missing", waitId("ex2_import_button", 5000));
                shot("cold-start-shelf");
            });
            step("import_pdf_epub_cbz_txt", () -> {
                titles.put("pdf", importBook("EXReader-Guide.pdf"));
                titles.put("epub", importBook("EXReader-Story.epub"));
                titles.put("cbz", importBook("EXReader-Comic.cbz"));
                titles.put("txt", importBook("EXReader-Text.txt"));
                assertNotNull("pdf card missing", waitText(titles.get("pdf"), 15000));
                assertNotNull("epub card missing", waitText(titles.get("epub"), 15000));
                assertNotNull("cbz card missing", waitText(titles.get("cbz"), 15000));
                assertNotNull("txt card missing", waitText(titles.get("txt"), 15000));
                shot("shelf-imported");
            });
            step("shelf_search_filter_and_sort", () -> {
                UiObject2 search = waitId("ex2_shelf_search", 5000);
                assertNotNull(search);
                search.setText(titles.get("cbz"));
                assertNotNull("comic search result missing", waitText(titles.get("cbz"), 10000));
                waitGoneText(titles.get("pdf"), 8000);
                assertTrue(text("ex2_shelf_summary").contains("1"));
                search.setText("");
                SystemClock.sleep(300);
                search.setText(titles.get("pdf"));
                assertNotNull("search restore failed", waitText(titles.get("pdf"), 10000));
                waitGoneText(titles.get("cbz"), 8000);
                assertTrue(text("ex2_shelf_summary").contains("1"));
                search.setText("");
                assertNotNull("search clear did not restore shelf",
                        waitText(titles.get("cbz"), 10000));
                clickDesc("排序方式");
                assertNotNull("sort dialog missing", waitText("书架排序", 8000));
                clickText("书名 · 升序");
                waitDescTextContains("排序方式", "书名", 8000);
                UiObject2 sortChip = waitDesc("排序方式", 8000);
                assertNotNull(sortChip);
                assertTrue("sort chip clipped past right edge: " + sortChip.getVisibleBounds()
                                + " screen=" + device.getDisplayWidth(),
                        sortChip.getVisibleBounds().right <= device.getDisplayWidth());
                assertTrue("sort chip not updated: " + textByDesc("排序方式"),
                        textByDesc("排序方式").contains("书名"));
                clickDesc("排序方式");
                assertNotNull(waitText("书架排序", 8000));
                clickText("最近阅读 · 降序");
                waitDescTextContains("排序方式", "最近阅读", 8000);
                assertTrue(textByDesc("排序方式").contains("最近阅读"));
                shot("shelf-search-sort");
            });
            step("pdf_reader_page_turn_and_original_export", () -> {
                openBook(titles.get("pdf"));
                assertTrue(waitPageLabel("第 1 / 5 页", 20000));
                assertTrue(text("ex2_reader_title").contains(titles.get("pdf")));
                UiObject2 btnTypo = waitDesc("排版与主题", 5000);
                UiObject2 btnSearch = waitDesc("书内搜索", 5000);
                UiObject2 btnMore = waitDesc("阅读更多操作", 5000);
                assertNotNull(btnTypo);
                assertNotNull(btnSearch);
                assertNotNull(btnMore);
                assertTrue("reader toolbar pills touch/overlap: " + btnTypo.getVisibleBounds()
                                + " vs " + btnSearch.getVisibleBounds(),
                        btnSearch.getVisibleBounds().left > btnTypo.getVisibleBounds().right);
                assertTrue("reader toolbar pills touch/overlap: " + btnSearch.getVisibleBounds()
                                + " vs " + btnMore.getVisibleBounds(),
                        btnMore.getVisibleBounds().left > btnSearch.getVisibleBounds().right);
                assertTrue("reader more pill clipped: " + btnMore.getVisibleBounds(),
                        btnMore.getVisibleBounds().right <= device.getDisplayWidth());
                shot("pdf-reader");
                clickId("ex2_next_page");
                assertTrue("PDF next page failed", waitPageLabel("第 2 / 5 页", 20000));
                clickId("ex2_prev_page");
                assertTrue("PDF previous page failed", waitPageLabel("第 1 / 5 页", 20000));
                clickId("ex2_next_page");
                assertTrue(waitPageLabel("第 2 / 5 页", 20000));
                clickAction("阅读更多操作");
                assertNotNull(waitText("阅读更多操作", 8000));
                clickText("导出原件");
                waitPicker();
                leavePicker();
                waitApp();
                String listing = runAs("ls", ORIGINAL_DIR);
                assertTrue("original export missing: " + listing, listing.contains(".pdf"));
                shot("pdf-original-export");
                clickId("ex2_prev_page");
                assertTrue("PDF did not return to page 1",
                        waitPageLabel("第 1 / 5 页", 20000));
                backToShelf();
            });
            step("epub_search_toc_typography_and_bookmark", () -> {
                openBook(titles.get("epub"));
                assertTrue(waitPageLabelStartsWith("第 ", 20000));
                shot("epub-reader");
                clickAction("打开目录");
                assertNotNull("TOC dialog missing", waitText("目录 / 按页入口", 10000));
                long deadline = SystemClock.uptimeMillis() + 20000;
                while (SystemClock.uptimeMillis() < deadline) {
                    String status = textByDesc("目录状态");
                    if (status.contains("目录") || status.contains("按页入口")) break;
                    SystemClock.sleep(200);
                }
                assertTrue("TOC did not settle: " + textByDesc("目录状态"),
                        !textByDesc("目录状态").isEmpty());
                shot("epub-toc");
                clickText("关闭");
                waitGoneText("目录 / 按页入口", 8000);
                clickDesc("书内搜索");
                assertNotNull("search dialog missing", waitText("书内搜索", 8000));
                UiObject2 input = waitDesc("书内搜索词", 8000);
                assertNotNull(input);
                input.setText("Alpha");
                clickText("搜索");
                assertNotNull("search failed: " + textByDesc("搜索状态"),
                        waitDescTextContains("搜索状态", "结果", 25000));
                UiObject2 results = waitDesc("搜索结果", 10000);
                assertNotNull("search results missing", results);
                List<UiObject2> rows = results.getChildren();
                UiObject2 hit = null;
                for (UiObject2 row : rows) {
                    CharSequence value = row.getText();
                    if (value != null && value.toString().contains("Alpha")) {
                        hit = row;
                        break;
                    }
                }
                assertNotNull("search hit missing", hit);
                hit.click();
                String jumped = waitIdTextContains("ex2_reader_status", "已跳转到搜索结果", 30000);
                assertTrue("search navigation failed: " + jumped, jumped.contains("已跳转到搜索结果"));
                assertNotNull("reader lost after search", waitId("ex2_reader_panel", 10000));
                clickAction("排版与主题");
                assertNotNull("typography dialog missing", waitText("排版与主题", 8000));
                UiObject2 night = waitDesc("主题：夜间", 8000);
                assertNotNull("night theme chip missing", night);
                night.click();
                clickText("应用");
                String applied = waitIdTextContains("ex2_reader_status", "排版与主题已应用", 45000);
                assertTrue("typography failed: " + applied, applied.contains("排版与主题已应用"));
                shot("epub-night-theme");
                clickAction("添加书签");
                String bookmark = waitIdTextContains("ex2_reader_status", "已添加书签", 20000);
                assertTrue("bookmark failed: " + bookmark, bookmark.contains("已添加书签"));
                shot("epub-bookmark");
                backToShelf();
            });
            step("txt_selection_highlight_note_export", () -> {
                openBook(titles.get("txt"));
                assertTrue(waitPageLabel("第 1 页", 20000));
                shot("txt-reader");
                clickAction("选择文字");
                waitIdTextContains("ex2_reader_status", "拖选文字", 8000);
                swipeLine("Native");
                waitIdTextContains("ex2_selection_preview", "已选", 10000);
                clickId("ex2_selection_highlight");
                assertNotNull("highlight color dialog missing", waitText("选择高亮颜色", 8000));
                clickText("琥珀黄");
                waitIdTextContains("ex2_reader_status", "高亮已保存", 20000);
                shot("txt-highlight");
                clickAction("选择文字");
                waitIdTextContains("ex2_reader_status", "拖选文字", 8000);
                swipeLine("Native");
                waitIdTextContains("ex2_selection_preview", "已选", 10000);
                clickId("ex2_selection_note");
                assertNotNull("note dialog missing", waitText("添加笔记", 8000));
                UiObject2 noteInput = waitDesc("批注笔记输入", 8000);
                assertNotNull(noteInput);
                noteInput.setText(NOTE_TEXT);
                clickText("保存");
                waitIdTextContains("ex2_reader_status", "笔记已保存", 20000);
                clickAction("添加书签");
                waitIdTextContains("ex2_reader_status", "已添加书签", 20000);
                clickAction("阅读更多操作");
                assertNotNull(waitText("阅读更多操作", 8000));
                clickText("页面笔记");
                assertNotNull(waitText("页面笔记 · 第 1 页", 8000));
                UiObject2 pageNote = waitDesc("页面笔记输入", 8000);
                assertNotNull(pageNote);
                pageNote.setText(PAGE_NOTE_TEXT);
                clickText("保存");
                waitIdTextContains("ex2_reader_status", "页面笔记已保存", 20000);
                clickAction("书签与批注");
                assertNotNull("annotations dialog missing", waitText("书签与批注", 8000));
                assertNotNull("annotation note row missing", waitTextContains(NOTE_TEXT, 10000));
                shot("txt-annotations");
                clickText("导出 Markdown");
                waitPicker();
                leavePicker();
                waitApp();
                String markdown = runAs("cat", EXPORT_MD);
                assertTrue("markdown export missing note: " + markdown, markdown.contains(NOTE_TEXT));
                assertTrue("markdown export missing page note", markdown.contains(PAGE_NOTE_TEXT));
                assertNotNull("reader missing after md cancel", waitId("ex2_reader_panel", 10000));
                clickAction("书签与批注");
                assertNotNull(waitText("书签与批注", 8000));
                clickText("导出 JSON");
                waitPicker();
                leavePicker();
                waitApp();
                String json = runAs("cat", EXPORT_JSON);
                assertTrue("json export missing schema", json.contains("exreader2-annotations-v1"));
                assertTrue("json export missing note", json.contains(NOTE_TEXT));
                assertNotNull("reader missing after json cancel", waitId("ex2_reader_panel", 10000));
            });
            step("txt_fullscreen_and_speech_safe", () -> {
                clickAction("切换全屏");
                assertNotNull("fullscreen label missing", waitText("退出全屏", 8000));
                shot("txt-fullscreen");
                clickAction("切换全屏");
                assertNotNull("fullscreen exit missing", waitText("全屏", 8000));
                clickAction("朗读当前页");
                SystemClock.sleep(1200);
                assertNotNull("reader lost during speech", waitId("ex2_reader_panel", 8000));
                String status = text("ex2_reader_status");
                assertFalse("speech produced no status", status == null || status.isEmpty());
                UiObject2 stop = device.findObject(By.text("停止朗读"));
                if (stop != null) {
                    stop.click();
                    SystemClock.sleep(300);
                }
                shot("txt-after-speech");
                backToShelf();
            });
            step("comic_spread_and_crop", () -> {
                openBook(titles.get("cbz"));
                String first = waitPageLabelRegex("^第 1 / (\\d+) 页$", 20000);
                Matcher matcher = Pattern.compile("^第 1 / (\\d+) 页$").matcher(first);
                assertTrue("comic page label: " + first, matcher.matches());
                int total = Integer.parseInt(matcher.group(1));
                assertTrue("comic fixture needs at least two pages", total >= 2);
                shot("comic-single");
                clickAction("漫画版式与裁边");
                assertNotNull("comic dialog missing", waitText("漫画版式与裁边", 8000));
                clickDesc("漫画双页");
                clickText("保守自动裁边");
                clickText("应用");
                waitIdTextContains("ex2_reader_status", "排版与主题已应用", 40000);
                clickId("ex2_next_page");
                long deadline = SystemClock.uptimeMillis() + 25000;
                String spread = "";
                while (SystemClock.uptimeMillis() < deadline) {
                    spread = text("ex2_page_label");
                    if (spread.contains("–") || spread.contains("-")) break;
                    SystemClock.sleep(200);
                }
                assertTrue("comic dual spread missing: " + spread,
                        spread.contains("–") || spread.contains("-"));
                assertTrue("comic spread did not start at page 2: " + spread, spread.contains("2"));
                shot("comic-spread");
                for (int attempt = 0; attempt < total; attempt++) {
                    String before = text("ex2_page_label");
                    clickId("ex2_next_page");
                    long atEnd = SystemClock.uptimeMillis() + 2000;
                    while (SystemClock.uptimeMillis() < atEnd && before.equals(text("ex2_page_label"))) {
                        SystemClock.sleep(150);
                    }
                    if (text("ex2_reader_status").contains("已经是最后一页")) break;
                }
                assertTrue("comic last page status missing", text("ex2_reader_status").contains("已经是最后一页"));
                backToShelf();
            });
            step("stats_and_sync_dialogs", () -> {
                clickId("ex2_stats_button");
                assertNotNull("stats dialog missing", waitText("阅读统计", 15000));
                assertNotNull("stats summary missing", waitTextContains("今日阅读", 10000));
                assertNotNull("goal row missing", waitTextContains("每日目标", 10000));
                shot("stats-dialog");
                clickText("关闭");
                waitGoneText("阅读统计", 8000);
                clickId("ex2_sync_button");
                UiObject2 syncStatus = waitDesc("同步状态", 10000);
                assertNotNull("sync status missing", syncStatus);
                assertTrue("sync should default offline: " + syncStatus.getText(),
                        syncStatus.getText() != null && syncStatus.getText().contains("默认离线"));
                UiObject2 consent = waitDesc("同意启用跨设备同步", 5000);
                assertNotNull("sync consent checkbox missing", consent);
                assertFalse("sync consent must default unchecked", consent.isChecked());
                assertNotNull("offline snapshot export button missing", waitText("导出快照", 5000));
                assertNotNull("offline snapshot import button missing", waitText("导入快照", 5000));
                assertNotNull("legacy cloud sync entry should stay clearly separated",
                        waitText("旧版云盘书库（可选）", 5000));
                shot("sync-dialog");
                clickText("关闭");
                waitGoneDesc("同步状态", 8000);
            });
            step("supported_formats_privacy_about", () -> {
                clickDesc("更多选项");
                assertNotNull(waitText("更多", 8000));
                clickText("支持的格式与限制");
                assertNotNull("format list missing", waitTextContains("11 类本地格式", 8000));
                assertNotNull("limit text missing", waitTextContains("32 MiB", 5000));
                shot("supported-formats");
                clickText("知道了");
                waitGoneText("支持的格式与限制", 8000);
                clickDesc("更多选项");
                assertNotNull(waitText("更多", 8000));
                clickText("隐私与本地数据");
                assertNotNull("privacy text missing", waitTextContains("默认完全离线", 8000));
                clickText("知道了");
                waitGoneText("隐私与本地数据", 8000);
                clickDesc("更多选项");
                assertNotNull(waitText("更多", 8000));
                clickText("关于 EXReader 2.0");
                assertNotNull("about text missing", waitTextContains("EXReader Android 2.0.0", 8000));
                shot("about-dialog");
                clickText("关闭");
                waitGoneText("关于 EXReader 2.0", 8000);
            });
            step("force_stop_and_resume_saved_page", () -> {
                openBook(titles.get("pdf"));
                assertTrue(waitPageLabel("第 1 / 5 页", 20000));
                clickId("ex2_next_page");
                assertTrue(waitPageLabel("第 2 / 5 页", 20000));
                backToShelf();
                device.executeShellCommand("am force-stop " + APP);
                assertTrue("process did not stop", device.executeShellCommand("pidof " + APP).trim().isEmpty());
                launch();
                assertNotNull("persisted pdf card missing", waitText(titles.get("pdf"), 15000));
                openBook(titles.get("pdf"));
                assertTrue("saved PDF page was not restored",
                        waitPageLabel("第 2 / 5 页", 25000));
                shot("persistence-resume");
                backToShelf();
            });
            step("ppt_and_pptx_import_render_nav_export_and_resume", () -> {
                titles.put("ppt", importBook("EXReader-Slides.ppt"));
                titles.put("pptx", importBook("EXReader-Deck.pptx"));
                assertNotNull("ppt card missing", shelfCard(titles.get("ppt")));
                assertNotNull("pptx card missing", shelfCard(titles.get("pptx")));

                openBook(titles.get("ppt"));
                assertTrue("PPT page 1 missing", waitPageLabel("第 1 / 20 页", 25000));
                shot("ppt-reader");
                clickId("ex2_next_page");
                assertTrue("PPT next page failed", waitPageLabel("第 2 / 20 页", 25000));
                clickAction("阅读更多操作");
                assertNotNull(waitText("阅读更多操作", 8000));
                clickText("导出原件");
                waitPicker();
                leavePicker();
                waitApp();
                String pptExport = runAs("ls", ORIGINAL_DIR);
                assertTrue("PPT original export missing: " + pptExport, pptExport.contains(".ppt"));
                backToShelf();

                openBook(titles.get("pptx"));
                assertTrue("PPTX page 1 missing", waitPageLabel("第 1 / 20 页", 25000));
                shot("pptx-reader");
                clickId("ex2_next_page");
                assertTrue("PPTX next page failed", waitPageLabel("第 2 / 20 页", 25000));
                clickAction("阅读更多操作");
                assertNotNull(waitText("阅读更多操作", 8000));
                clickText("导出原件");
                waitPicker();
                leavePicker();
                waitApp();
                String pptxExport = runAs("ls", ORIGINAL_DIR);
                assertTrue("PPTX original export missing: " + pptxExport,
                        pptxExport.contains(".pptx"));
                backToShelf();

                device.executeShellCommand("am force-stop " + APP);
                assertTrue("process did not stop for PPT resume",
                        device.executeShellCommand("pidof " + APP).trim().isEmpty());
                launch();
                assertNotNull("persisted ppt card missing", shelfCard(titles.get("ppt")));
                openBook(titles.get("ppt"));
                assertTrue("saved PPT page 2 was not restored",
                        waitPageLabel("第 2 / 20 页", 25000));
                shot("ppt-resume");
                backToShelf();
            });
            step("large_pdf", () -> largeBook("EXReader-Atlas.pdf", "pdf"));
            step("large_cbz", () -> largeBook("EXReader-Panels.cbz", "cbz"));
        } finally {
            try {
                if (cases.isEmpty() || !"pass".equals(cases.get(cases.size() - 1).optString("status"))) {
                    captureFailure();
                }
            } catch (Throwable ignored) { }
            writeReport();
        }
        int failed = 0;
        for (JSONObject row : cases) if (!"pass".equals(row.optString("status"))) failed++;
        assertTrue(failed + " EXReader 2.0 walkthrough cases failed", failed == 0);
    }

    private void largeBook(String name, String format) throws Exception {
        JSONObject timing = new JSONObject();
        long start = SystemClock.elapsedRealtime();
        String title = importBook(name);
        timing.put("picker_to_shelf_ms", SystemClock.elapsedRealtime() - start);
        start = SystemClock.elapsedRealtime();
        openBook(title);
        assertTrue("first large page missing", waitPageLabel("第 1 / 12 页", 30000));
        timing.put("open_first_ms", SystemClock.elapsedRealtime() - start);
        if ("cbz".equals(format)) {
            clickAction("漫画版式与裁边");
            clickDesc("漫画单页");
            clickText("应用");
            waitIdTextContains("ex2_reader_status", "排版与主题已应用", 40000);
        }
        shot("large-" + format + "-first");
        start = SystemClock.elapsedRealtime();
        clickId("ex2_next_page");
        assertTrue("large page turn failed", waitPageLabel("第 2 / 12 页", 30000));
        timing.put("next_ms", SystemClock.elapsedRealtime() - start);
        if ("pdf".equals(format)) {
            clickAction("选择文字");
            waitIdTextContains("ex2_reader_status", "拖选文字", 8000);
            swipeLine("Panel");
            waitIdTextContains("ex2_selection_preview", "已选", 10000);
            shot("large-pdf-selection");
            clickId("ex2_selection_cancel");
            clickDesc("书内搜索");
            UiObject2 query = waitDesc("书内搜索词", 8000);
            assertNotNull("large PDF search unavailable", query);
            query.setText("Panel");
            clickText("搜索");
            assertNotNull("expected one result on each PDF page",
                    waitDescTextContains("搜索状态", "12 个结果", 30000));
            UiObject2 first = waitText("第 1 页 · Panel", 8000);
            assertNotNull("missing first large PDF result", first);
            first.click();
            waitIdTextContains("ex2_reader_status", "已跳转到搜索结果", 30000);
            assertTrue("large PDF match not resolved", waitPageLabel("第 1 / 12 页", 20000));
            shot("large-pdf-search");
        }
        clickAction("打开目录");
        UiObject2 input = waitDesc("大文件页码", 8000);
        assertNotNull("large page picker missing", input);
        input.setText("12");
        start = SystemClock.elapsedRealtime();
        clickText("跳转");
        assertTrue("large last page missing", waitPageLabel("第 12 / 12 页", 30000));
        timing.put("jump_last_ms", SystemClock.elapsedRealtime() - start);
        shot("large-" + format + "-last");
        String pid = device.executeShellCommand("pidof " + APP).trim();
        assertTrue("no live reader process", pid.matches("[0-9]+"));
        String memory = device.executeShellCommand("run-as " + APP + " cat /proc/" + pid
                + "/status | grep -E '^Vm(HWM|RSS|Peak):'") + "\n"
                + device.executeShellCommand("dumpsys meminfo " + APP);
        Files.write(new File(evidenceDir, "large-" + format + "-memory.txt").toPath(),
                memory.getBytes(StandardCharsets.UTF_8));
        clickAction("阅读更多操作");
        clickText("导出原件");
        waitPicker();
        leavePicker();
        waitApp();
        backToShelf();
        device.executeShellCommand("am force-stop " + APP);
        assertTrue("process did not stop", device.executeShellCommand("pidof " + APP).trim().isEmpty());
        start = SystemClock.elapsedRealtime();
        launch();
        openBook(title);
        assertTrue("large progress missing", waitPageLabel("第 12 / 12 页", 30000));
        timing.put("cold_launch_resume_ms", SystemClock.elapsedRealtime() - start);
        Files.write(new File(evidenceDir, "large-" + format + "-timing.json").toPath(),
                timing.toString(2).getBytes(StandardCharsets.UTF_8));
        shot("large-" + format + "-resume");
        backToShelf();
    }

    private void step(String name, Body body) throws Throwable {
        currentCase = name;
        JSONObject row = new JSONObject();
        row.put("name", name);
        long start = SystemClock.elapsedRealtime();
        try {
            body.run();
            row.put("status", "pass");
            row.put("elapsed_ms", SystemClock.elapsedRealtime() - start);
            cases.add(row);
        } catch (Throwable error) {
            lastFailure = error;
            row.put("status", "fail");
            row.put("elapsed_ms", SystemClock.elapsedRealtime() - start);
            row.put("error", String.valueOf(error));
            row.put("stack", android.util.Log.getStackTraceString(error));
            cases.add(row);
            throw error;
        }
    }

    private void captureFailure() {
        String base = "failure-" + currentCase;
        try {
            device.takeScreenshot(new File(evidenceDir, base + ".png"));
        } catch (Throwable ignored) { }
        try {
            device.dumpWindowHierarchy(new File(evidenceDir, base + ".xml"));
        } catch (Throwable ignored) { }
        try {
            StringBuilder diagnostics = new StringBuilder();
            diagnostics.append("case=").append(currentCase).append('\n');
            diagnostics.append("reader_status=").append(text("ex2_reader_status")).append('\n');
            diagnostics.append("shelf_status=").append(text("ex2_shelf_status")).append('\n');
            if (lastFailure != null) {
                diagnostics.append("exception=\n")
                        .append(android.util.Log.getStackTraceString(lastFailure)).append('\n');
            }
            try {
                diagnostics.append("resumed_activity=\n").append(device.executeShellCommand(
                        "dumpsys activity activities | grep -E 'mResumedActivity|topResumedActivity'"));
            } catch (Throwable ignored) { }
            Files.write(new File(evidenceDir, base + "-diagnostics.txt").toPath(),
                    diagnostics.toString().getBytes(StandardCharsets.UTF_8));
        } catch (Throwable ignored) { }
    }

    private void writeReport() {
        try {
            JSONObject report = new JSONObject();
            report.put("schema", 1);
            report.put("source_sha", args.getString("exr_source_sha", ""));
            report.put("run_id", args.getString("exr_run_id", ""));
            report.put("attempt", args.getString("exr_attempt", ""));
            report.put("package", APP);
            report.put("api", Build.VERSION.SDK_INT);
            report.put("model", Build.MODEL);
            report.put("device_is_emulator", Build.FINGERPRINT.contains("generic")
                    || Build.HARDWARE.contains("ranchu") || Build.PRODUCT.contains("sdk"));
            report.put("started_at", new SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ssXXX", Locale.US)
                    .format(new Date(startedAt)));
            report.put("duration_ms", System.currentTimeMillis() - startedAt);
            JSONArray rows = new JSONArray();
            int passed = 0, failed = 0;
            for (JSONObject row : cases) {
                rows.put(row);
                if ("pass".equals(row.optString("status"))) passed++;
                else failed++;
            }
            report.put("cases", rows);
            report.put("screenshots", new JSONArray(screenshots));
            report.put("summary", new JSONObject().put("total", cases.size())
                    .put("passed", passed).put("failed", failed).put("skipped", 0));
            report.put("passed", failed == 0 && cases.size() > 0);
            Files.write(new File(evidenceDir, "validation.json").toPath(),
                    report.toString(2).getBytes(StandardCharsets.UTF_8));
        } catch (Throwable error) {
            try {
                Files.write(new File(evidenceDir, "validation-write-error.txt").toPath(),
                        String.valueOf(error).getBytes(StandardCharsets.UTF_8));
            } catch (Throwable ignored) { }
        }
    }

    private void launch() throws Exception {
        device.executeShellCommand("am start -W -n " + APP + "/.ExReader2Activity");
        assertNotNull("shelf did not appear", waitId("ex2_shelf_panel", 30000));
        device.waitForIdle();
    }

    // Recently opened books sort ahead of new imports. A partially visible
    // cover can expose its description before its title is actually clickable.
    private UiObject2 shelfCard(String title) throws Exception {
        UiObject2 card = waitText(title, 1500);
        if (card != null) return card;
        UiObject2 grid = waitId("ex2_book_grid", 10000);
        assertNotNull("shelf grid missing", grid);
        Rect bounds = grid.getVisibleBounds();
        int x = bounds.centerX();
        int top = bounds.top + bounds.height() / 5;
        int bottom = bounds.bottom - bounds.height() / 5;
        for (int i = 0; i < 8; i++) {
            boolean forward = i < 4;
            device.swipe(x, forward ? bottom : top, x, forward ? top : bottom, 32);
            device.waitForIdle(1000);
            card = waitText(title, 1200);
            if (card != null) return card;
        }
        return null;
    }

    private void openBook(String title) throws Exception {
        UiObject2 card = shelfCard(title);
        assertNotNull("book card missing: " + title, card);
        card.click();
        assertNotNull("reader panel missing", waitId("ex2_reader_panel", 30000));
        String status = waitIdTextContains("ex2_reader_status", "已打开《", 45000);
        assertTrue("book did not open: " + status, status.contains("已打开《"));
    }

    private void backToShelf() throws Exception {
        clickId("ex2_back_button");
        assertNotNull("shelf missing after back", waitId("ex2_shelf_panel", 20000));
        SystemClock.sleep(300);
    }

    private String importBook(String fileName) throws Exception {
        String previous = text("ex2_shelf_status");
        clickId("ex2_import_button");
        waitPicker();
        pickFileInPicker(fileName);
        waitApp();
        assertNotNull("shelf missing after picker", waitId("ex2_shelf_panel", 20000));
        long deadline = SystemClock.uptimeMillis() + 90000;
        String status = "";
        while (SystemClock.uptimeMillis() < deadline) {
            status = text("ex2_shelf_status");
            if (!status.equals(previous) && (status.contains("已导入《") || status.contains("已在书架中《"))
                    && status.contains("》")) break;
            SystemClock.sleep(250);
        }
        Matcher matcher = Pattern.compile("《(.+)》").matcher(status);
        assertTrue("import status missing title: " + status, matcher.find());
        String title = matcher.group(1);
        assertNotNull("imported card missing: " + title, shelfCard(title));
        SystemClock.sleep(300);
        return title;
    }

    private void pickFileInPicker(String fileName) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 30000;
        int swipes = 0;
        while (SystemClock.uptimeMillis() < deadline) {
            UiObject2 file = device.findObject(By.textContains(fileName));
            if (file != null && file.isEnabled() && file.getVisibleBounds().width() > 0) {
                file.click();
                SystemClock.sleep(600);
                if (!device.hasObject(By.pkg(APP))) {
                    UiObject2 open = findLabel("Open");
                    if (open == null) open = findLabel("Select");
                    if (open == null) open = findLabel("打开");
                    if (open != null && open.isEnabled()) open.click();
                }
                if (Boolean.TRUE.equals(device.wait(Until.hasObject(By.pkg(APP)), 15000))) return;
                throw new AssertionError("picker did not return after selecting " + fileName);
            }
            if (device.hasObject(By.textContains("Files in Download"))) {
                boolean forward = (swipes++ / 3) % 2 == 0;
                int x = device.getDisplayWidth() / 2;
                int bottom = (int)(device.getDisplayHeight() * 0.78);
                int top = (int)(device.getDisplayHeight() * 0.25);
                device.swipe(x, forward ? bottom : top, x, forward ? top : bottom, 24);
                SystemClock.sleep(600);
                continue;
            }
            UiObject2 folder = findLabel("Download");
            if (folder == null) folder = findLabel("Downloads");
            if (folder != null && folder.getVisibleBounds().width() > 0) {
                folder.click();
                SystemClock.sleep(700);
                continue;
            }
            UiObject2 roots = device.findObject(By.descContains("Show roots"));
            if (roots == null) roots = device.findObject(By.descContains("显示根目录"));
            if (roots != null) {
                roots.click();
                SystemClock.sleep(500);
                continue;
            }
            SystemClock.sleep(250);
        }
        throw new AssertionError("picker never listed " + fileName);
    }

    private void waitPicker() {
        long deadline = SystemClock.uptimeMillis() + 30000;
        while (SystemClock.uptimeMillis() < deadline) {
            if (device.hasObject(By.pkg(PICKER))
                    || device.hasObject(By.pkg("com.google.android.documentsui"))) return;
            SystemClock.sleep(200);
        }
        throw new AssertionError("system document picker did not open; reader_status="
                + text("ex2_reader_status") + "; shelf_status=" + text("ex2_shelf_status"));
    }

    private void leavePicker() {
        for (int attempt = 0; attempt < 6; attempt++) {
            if (device.hasObject(By.pkg(APP))) return;
            device.pressBack();
            if (Boolean.TRUE.equals(device.wait(Until.hasObject(By.pkg(APP)), 2500))) {
                device.waitForIdle();
                return;
            }
        }
        assertTrue("system document picker did not close", device.hasObject(By.pkg(APP)));
    }

    private void waitApp() throws Exception {
        assertTrue("application window did not return",
                Boolean.TRUE.equals(device.wait(Until.hasObject(By.pkg(APP)), 20000)));
        device.waitForIdle();
    }

    private void swipeLine(String needle) throws Exception {
        UiObject2 reader = waitId("ex2_reader_view", 10000);
        assertNotNull("reader view missing", reader);
        Rect readerBounds = reader.getVisibleBounds();
        long deadline = SystemClock.uptimeMillis() + 15000;
        while (SystemClock.uptimeMillis() < deadline) {
            for (UiObject2 object : device.findObjects(By.textContains(needle))) {
                Rect bounds = object.getVisibleBounds();
                if (bounds.width() <= 0 || bounds.height() <= 0) continue;
                if (bounds.top >= readerBounds.top - 2 && bounds.bottom <= readerBounds.bottom + 2) {
                    device.swipe(bounds.left + 8, bounds.centerY(), bounds.right - 8,
                            bounds.centerY(), 30);
                    SystemClock.sleep(350);
                    return;
                }
            }
            SystemClock.sleep(200);
        }
        throw new AssertionError("no readable page line containing " + needle);
    }

    private void shot(String name) throws Exception {
        SystemClock.sleep(250);
        device.waitForIdle();
        String fileName = String.format(Locale.US, "%02d-%s.png", ++shotSequence, name);
        File file = new File(shotDir, fileName);
        for (int attempt = 0; attempt < 3; attempt++) {
            try {
                if (device.takeScreenshot(file)) {
                    screenshots.add(fileName);
                    return;
                }
            } catch (Throwable ignored) { }
            SystemClock.sleep(300);
        }
    }

    private String runAs(String command, String path) throws Exception {
        return device.executeShellCommand("run-as " + APP + " " + command + " " + path);
    }

    private UiObject2 waitId(String id, long timeout) {
        return device.wait(Until.findObject(By.res(APP + ":id/" + id)), timeout);
    }

    private UiObject2 waitDesc(String desc, long timeout) {
        return device.wait(Until.findObject(By.desc(desc)), timeout);
    }

    private UiObject2 waitText(String text, long timeout) {
        return device.wait(Until.findObject(By.text(text)), timeout);
    }

    private UiObject2 waitTextContains(String text, long timeout) {
        return device.wait(Until.findObject(By.textContains(text)), timeout);
    }

    private UiObject2 waitDescTextContains(String desc, String needle, long timeout) {
        long deadline = SystemClock.uptimeMillis() + timeout;
        while (SystemClock.uptimeMillis() < deadline) {
            String value = textByDesc(desc);
            if (value.contains(needle)) {
                UiObject2 object = device.findObject(By.desc(desc));
                if (object != null) return object;
            }
            SystemClock.sleep(150);
        }
        return null;
    }

    private void clickId(String id) throws Exception {
        UiObject2 object = waitId(id, 10000);
        assertNotNull("control missing: " + id, object);
        assertTrue("control disabled: " + id, object.isEnabled());
        object.click();
        SystemClock.sleep(200);
    }

    private void clickDesc(String desc) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 12000;
        while (SystemClock.uptimeMillis() < deadline) {
            UiObject2 object = device.findObject(By.desc(desc));
            if (object != null && object.isEnabled() && object.getVisibleBounds().width() > 0) {
                object.click();
                SystemClock.sleep(200);
                return;
            }
            SystemClock.sleep(150);
        }
        throw new AssertionError("control missing by description: " + desc);
    }

    private void clickAction(String desc) throws Exception {
        try {
            clickDesc(desc);
            return;
        } catch (AssertionError hidden) {
            UiObject2 scroll = waitId("ex2_reader_actions_scroll", 4000);
            if (scroll != null) {
                Rect bounds = scroll.getVisibleBounds();
                if (bounds.width() > 0) {
                    for (int attempt = 0; attempt < 4; attempt++) {
                        device.swipe(bounds.right - 20, bounds.centerY(),
                                bounds.left + 20, bounds.centerY(), 200);
                        SystemClock.sleep(300);
                        try {
                            clickDesc(desc);
                            return;
                        } catch (AssertionError ignored) { }
                    }
                }
            }
            throw hidden;
        }
    }

    private void clickText(String text) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 12000;
        while (SystemClock.uptimeMillis() < deadline) {
            for (UiObject2 object : device.findObjects(By.text(text))) {
                if (object.isEnabled() && object.getVisibleBounds().width() > 0) {
                    object.click();
                    SystemClock.sleep(200);
                    return;
                }
            }
            SystemClock.sleep(150);
        }
        throw new AssertionError("text control missing: " + text);
    }

    private UiObject2 findLabel(String label) {
        for (UiObject2 object : device.findObjects(By.textContains(label))) {
            CharSequence value = object.getText();
            if (value != null && value.toString().trim().equalsIgnoreCase(label)) return object;
        }
        return null;
    }

    private String text(String id) {
        UiObject2 object = device.findObject(By.res(APP + ":id/" + id));
        if (object == null) return "";
        CharSequence value = object.getText();
        return value == null ? "" : value.toString();
    }

    private String textByDesc(String desc) {
        UiObject2 object = device.findObject(By.desc(desc));
        if (object == null) return "";
        CharSequence value = object.getText();
        return value == null ? "" : value.toString();
    }

    private void waitGoneText(String text, long timeout) {
        long deadline = SystemClock.uptimeMillis() + timeout;
        while (SystemClock.uptimeMillis() < deadline) {
            boolean present = false;
            for (UiObject2 object : device.findObjects(By.text(text))) {
                if (object.getVisibleBounds().width() > 0) {
                    present = true;
                    break;
                }
            }
            if (!present) return;
            SystemClock.sleep(150);
        }
        throw new AssertionError("text still visible: " + text);
    }

    private void waitGoneDesc(String desc, long timeout) {
        long deadline = SystemClock.uptimeMillis() + timeout;
        while (SystemClock.uptimeMillis() < deadline) {
            if (!device.hasObject(By.desc(desc))) return;
            SystemClock.sleep(150);
        }
        throw new AssertionError("description still visible: " + desc);
    }

    private boolean waitPageLabel(String exact, long timeout) {
        long deadline = SystemClock.uptimeMillis() + timeout;
        while (SystemClock.uptimeMillis() < deadline) {
            if (text("ex2_page_label").equals(exact)) return true;
            SystemClock.sleep(150);
        }
        return false;
    }

    private boolean waitPageLabelStartsWith(String prefix, long timeout) {
        long deadline = SystemClock.uptimeMillis() + timeout;
        while (SystemClock.uptimeMillis() < deadline) {
            if (text("ex2_page_label").startsWith(prefix) && text("ex2_page_label").length() > prefix.length())
                return true;
            SystemClock.sleep(150);
        }
        return false;
    }

    private String waitPageLabelRegex(String regex, long timeout) {
        Pattern pattern = Pattern.compile(regex);
        long deadline = SystemClock.uptimeMillis() + timeout;
        String value = "";
        while (SystemClock.uptimeMillis() < deadline) {
            value = text("ex2_page_label");
            if (pattern.matcher(value).matches()) return value;
            SystemClock.sleep(150);
        }
        return value;
    }

    private String waitIdTextContains(String id, String needle, long timeout) {
        long deadline = SystemClock.uptimeMillis() + timeout;
        String value = "";
        while (SystemClock.uptimeMillis() < deadline) {
            value = text(id);
            if (value.contains(needle)) return value;
            SystemClock.sleep(150);
        }
        return value;
    }
}
