// SPDX-License-Identifier: MIT
package org.exreader.host;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RectF;
import android.util.AttributeSet;
import android.view.View;

/** Quiet hand-drawn book illustration used by the empty shelf state. */
public final class V2EmptyArtView extends View {
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint line = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path path = new Path();
    private int paper = 0xFFF5F0E4;
    private int ink = 0xFF2B2722;
    private int accent = 0xFFB6873B;

    public V2EmptyArtView(Context context, AttributeSet attrs) {
        super(context, attrs);
        line.setStyle(Paint.Style.STROKE);
        line.setStrokeCap(Paint.Cap.ROUND);
        line.setStrokeJoin(Paint.Join.ROUND);
    }

    void setPalette(int foreground, int accentColor, int background) {
        this.ink = foreground;
        this.accent = accentColor;
        this.paper = background;
        invalidate();
    }

    @Override protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        float w = getWidth(), h = getHeight();
        float cx = w / 2f, top = h * 0.10f, bottom = h * 0.88f, half = Math.min(w * 0.32f, h * 0.42f);
        // Soft shadow
        paint.setStyle(Paint.Style.FILL);
        paint.setColor(0x22000000);
        canvas.drawOval(new RectF(cx - half * 1.15f, bottom - 8f, cx + half * 1.15f, bottom + 6f), paint);
        // Left page
        paint.setColor(blend(paper, Color.WHITE, 0.35f));
        path.reset();
        path.moveTo(cx, top + h * 0.12f);
        path.cubicTo(cx - half * 0.45f, top + h * 0.05f, cx - half, top + h * 0.07f, cx - half * 1.10f, top + h * 0.16f);
        path.lineTo(cx - half * 1.10f, bottom - h * 0.04f);
        path.cubicTo(cx - half * 0.72f, bottom - h * 0.11f, cx - half * 0.30f, bottom - h * 0.10f, cx, bottom - h * 0.02f);
        path.close();
        canvas.drawPath(path, paint);
        // Right page
        paint.setColor(paper);
        path.reset();
        path.moveTo(cx, top + h * 0.12f);
        path.cubicTo(cx + half * 0.45f, top + h * 0.05f, cx + half, top + h * 0.07f, cx + half * 1.10f, top + h * 0.16f);
        path.lineTo(cx + half * 1.10f, bottom - h * 0.04f);
        path.cubicTo(cx + half * 0.72f, bottom - h * 0.11f, cx + half * 0.30f, bottom - h * 0.10f, cx, bottom - h * 0.02f);
        path.close();
        canvas.drawPath(path, paint);
        // Outlines and spine
        line.setColor(withAlpha(ink, 150));
        line.setStrokeWidth(Math.max(2f, w * 0.015f));
        canvas.drawLine(cx, top + h * 0.12f, cx, bottom - h * 0.02f, line);
        paint.setStyle(Paint.Style.STROKE);
        paint.setColor(withAlpha(ink, 75));
        paint.setStrokeWidth(Math.max(1.5f, w * 0.010f));
        canvas.drawPath(path, paint);
        // Text lines on the pages
        line.setColor(withAlpha(ink, 90));
        line.setStrokeWidth(Math.max(1.5f, w * 0.011f));
        for (int i = 0; i < 3; i++) {
            float y = top + h * (0.34f + i * 0.14f);
            canvas.drawLine(cx - half * 0.84f, y, cx - half * 0.18f, y, line);
            canvas.drawLine(cx + half * 0.18f, y, cx + half * (i == 2 ? 0.55f : 0.82f), y, line);
        }
        // Golden bookmark
        paint.setStyle(Paint.Style.FILL);
        paint.setColor(accent);
        path.reset();
        path.moveTo(cx + half * 0.40f, top + h * 0.04f);
        path.lineTo(cx + half * 0.68f, top + h * 0.04f);
        path.lineTo(cx + half * 0.68f, top + h * 0.34f);
        path.lineTo(cx + half * 0.54f, top + h * 0.25f);
        path.lineTo(cx + half * 0.40f, top + h * 0.34f);
        path.close();
        canvas.drawPath(path, paint);
    }

    private static int withAlpha(int color, int alpha) {
        return (color & 0x00FFFFFF) | (Math.max(0, Math.min(255, alpha)) << 24);
    }

    private static int blend(int a, int b, float ratio) {
        int ar = (a >> 16) & 255, ag = (a >> 8) & 255, ab = a & 255;
        int br = (b >> 16) & 255, bg = (b >> 8) & 255, bb = b & 255;
        int r = Math.round(ar + (br - ar) * ratio);
        int g = Math.round(ag + (bg - ag) * ratio);
        int bl = Math.round(ab + (bb - ab) * ratio);
        return Color.rgb(r, g, bl);
    }
}
