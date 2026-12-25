// SPDX-License-Identifier: MIT
package org.exreader.host;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import org.exreader.EXReader;

/** Worker-owned SDK source. Only the requested page crosses JNI. */
final class NativeLarge implements AutoCloseable {
    static { System.loadLibrary("exreader_host"); }
    static final long SMALL_LIMIT = 32L << 20;
    private long handle;
    final int count;
    final boolean canCopy, canAnnotate;
    private final long bookId;

    static NativeLibrary.ImportResult importFile(NativeLibrary db, String path, int format,
                                                  String title, HostTask task) throws IOException {
        task.check();
        long[] result = nativeImport(db.checked(), path, format, title, task);
        return new NativeLibrary.ImportResult(result[0], result[1] != 0);
    }

    static String cacheRoot(android.content.Context context) {
        try {
            File parent = context.getCacheDir().getCanonicalFile();
            File dir = new File(parent, "large-docs2");
            if (!dir.isDirectory() && !dir.mkdir()) return null;
            return dir.equals(dir.getCanonicalFile()) ? dir.getAbsolutePath() : null;
        } catch (IOException | SecurityException ignored) {
            return null;
        }
    }

    static void cache(android.content.Context context, int format, String path,
                      long bytes, String sha, HostTask task) throws IOException {
        String root = cacheRoot(context);
        if (root != null) nativeCache(root, format, path, bytes, sha, task);
        if (task != null) task.check();
    }

    NativeLarge(NativeLibrary db, long book, int format, byte[] font, HostTask task,
                String root, BookStore.VerifiedSource identity)
            throws IOException {
        task.check();
        bookId = book;
        if (identity == null || identity.book.id != book || identity.book.format != format)
            throw new IOException("原件身份不一致");
        int[] info = new int[4];
        handle = nativeOpen(db.checked(), book, format, font, task, info,
                root, identity.bytes, identity.sha256);
        if (handle == 0) throw new IOException("无法打开分段读取的文件");
        count = info[0];
        canCopy = info[1] != 0;
        canAnnotate = info[2] != 0;
        if (BuildConfig.DEBUG) android.util.Log.i("EXR2Large",
                "format=" + format + " cache_hit=" + info[3]);
    }

    double[] viewport(int page, HostTask task) {
        return nativeViewport(handle, page, task);
    }

    NativeFixed.Frame render(int page, double scale, HostTask task) {
        int[] meta = new int[4];
        byte[] rgba = nativeRender(handle, page, scale, task, meta);
        return new NativeFixed.Frame(meta, rgba, Integer.toString(page));
    }

    EXReader.TextPage text(int page, HostTask task) {
        return canCopy ? nativeText(handle, page, task) : null;
    }

    /** Page and UTF-8 cursor for one immutable SDK book. No page text survives a scan. */
    final class Search {
        final String query;
        final byte[] needle;
        int page;
        long from;

        Search(String query) {
            this.query = query;
            needle = query.getBytes(StandardCharsets.UTF_8);
        }

        NativeSearch.Batch next(HostTask task) throws IOException {
            if (!canCopy || handle == 0) throw new IOException("无法读取此 PDF 的文本");
            ArrayList<NativeSearch.Hit> hits = new ArrayList<>();
            while (page < count && hits.size() < 32) {
                task.check();
                long[] results = nativeFind(handle, page, from, needle, task);
                if (results == null || results.length == 0) {
                    page++;
                    from = 0;
                    continue;
                }
                int i = 0;
                for (; i < results.length && hits.size() < 32; i += 2) {
                    from = results[i + 1];
                    hits.add(new NativeSearch.Hit(NativeSearch.FIXED, page, results[i], from,
                            new String[]{Long.toString(bookId), "", Integer.toString(page), ""},
                            new byte[][]{needle, new byte[0], new byte[0]}));
                }
                if (i == results.length && results.length < 64) {
                    page++;
                    from = 0;
                }
            }
            task.check();
            return new NativeSearch.Batch(hits.toArray(new NativeSearch.Hit[0]), page == count);
        }
    }

    NativeSearch.Match resolve(NativeSearch.Hit hit, HostTask task) throws IOException {
        if (!canCopy || !Long.toString(bookId).equals(hit.key) || hit.mode != NativeSearch.FIXED
                || hit.unit < 0 || hit.unit >= count) throw new IOException("搜索结果已失效");
        long[] ranges = nativeFind(handle, (int)hit.unit, hit.start, hit.bytes()[0], task);
        if (ranges == null || ranges.length < 2 || ranges[0] != hit.start || ranges[1] != hit.end)
            throw new IOException("搜索位置已改变");
        return new NativeSearch.Match(new long[]{NativeSearch.FOUND, hit.unit, hit.start, hit.end});
    }

    @Override public void close() {
        if (handle != 0) nativeClose(handle);
        handle = 0;
    }

    private static native long[] nativeImport(long db, String path, int format, String title, HostTask task);
    private static native void nativeCache(String root, int format, String path, long bytes,
                                           String sha, HostTask task);
    private static native long nativeOpen(long db, long book, int format, byte[] font, HostTask task,
                                          int[] info, String root, long bytes, String sha);
    private static native double[] nativeViewport(long handle, int page, HostTask task);
    private static native byte[] nativeRender(long handle, int page, double scale, HostTask task, int[] meta);
    private static native EXReader.TextPage nativeText(long handle, int page, HostTask task);
    private static native long[] nativeFind(long handle, int page, long from, byte[] query, HostTask task);
    private static native void nativeClose(long handle);
}
