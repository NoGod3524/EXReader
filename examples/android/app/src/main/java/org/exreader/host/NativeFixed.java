// SPDX-License-Identifier: MIT
package org.exreader.host;

import android.graphics.Bitmap;
import java.nio.ByteBuffer;

/**
 * App-local JNI wrapper over the public SDK 3.42 {@code exr_fixed_open_memory} /
 * {@code exr_fixed_render} API for fixed-layout PowerPoint decks ({@code EXR_PPT}
 * and {@code EXR_PPTX}).
 */
final class NativeFixed implements AutoCloseable {
    static { System.loadLibrary("exreader_host"); }

    private final Thread owner = Thread.currentThread();
    private long handle;
    private final String[] pages;

    static final class Frame {
        final int[] meta;
        final byte[] pixels;
        final String pageId;

        Frame(int[] meta, byte[] pixels, String pageId) {
            if (meta == null || meta.length != 4 || meta[0] <= 0 || meta[1] <= 0
                    || meta[3] != 4 || pixels == null
                    || (long) meta[2] * meta[1] != pixels.length) {
                throw new IllegalStateException("Incomplete PowerPoint SDK render frame");
            }
            this.meta = meta;
            this.pixels = pixels;
            this.pageId = pageId == null ? "" : pageId;
        }

        Bitmap bitmap() {
            int width = meta[0], height = meta[1], stride = meta[2];
            Bitmap bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888);
            try {
                if (stride == width * 4) {
                    bitmap.copyPixelsFromBuffer(ByteBuffer.wrap(pixels));
                } else {
                    byte[] packed = new byte[width * height * 4];
                    for (int y = 0; y < height; y++) {
                        System.arraycopy(pixels, y * stride, packed, y * width * 4, width * 4);
                    }
                    bitmap.copyPixelsFromBuffer(ByteBuffer.wrap(packed));
                }
                return bitmap;
            } catch (RuntimeException | Error error) {
                bitmap.recycle();
                throw error;
            }
        }
    }

    NativeFixed(int format, byte[] bytes, byte[] fallbackFont, HostTask task) throws Exception {
        if (format != NativeLibrary.FORMAT_PPT && format != NativeLibrary.FORMAT_PPTX) {
            throw new IllegalArgumentException("Unsupported fixed slide format: " + format);
        }
        if (bytes == null || bytes.length == 0 || bytes.length > 32 * 1024 * 1024) {
            throw new IllegalArgumentException("PowerPoint input exceeds 32 MiB limit or is empty");
        }
        if (task != null) task.check();
        handle = nativeOpen(format, bytes, fallbackFont, task);
        if (handle == 0) throw new IllegalStateException("PowerPoint document did not open");
        try {
            pages = nativePages(handle);
            if (pages == null || pages.length == 0) {
                throw new IllegalStateException("PowerPoint document has no slides");
            }
        } catch (Exception | Error error) {
            nativeClose(handle);
            handle = 0;
            throw error;
        }
    }

    private long checked() {
        if (Thread.currentThread() != owner) {
            throw new IllegalStateException("PowerPoint reader belongs to its opening thread");
        }
        if (handle == 0) throw new IllegalStateException("PowerPoint reader is closed");
        return handle;
    }

    int count() {
        checked();
        return pages.length;
    }

    String pageId(int page) {
        checked();
        if (page < 0 || page >= pages.length) {
            throw new IllegalArgumentException("PowerPoint slide index out of range");
        }
        return pages[page];
    }

    Frame render(int page, double scale, HostTask task) throws Exception {
        if (task != null) task.check();
        Frame frame = nativeRender(checked(), page, scale, task);
        if (task != null) task.check();
        return frame;
    }

    @Override public void close() {
        if (handle == 0) return;
        checked();
        nativeClose(handle);
        handle = 0;
    }

    private static native long nativeOpen(int format, byte[] bytes, byte[] fallbackFont, HostTask task);
    private static native String[] nativePages(long handle);
    private static native Frame nativeRender(long handle, int page, double scale, HostTask task);
    private static native void nativeClose(long handle);
}
