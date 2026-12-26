// SPDX-License-Identifier: MIT
package org.exreader.host;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.view.View;

/** Seven-day reading time bar chart for the native statistics panel. */
final class V2BarChartView extends View {
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint text = new Paint(Paint.ANTI_ALIAS_FLAG);
    private long[] seconds = new long[0];
    private String[] labels = new String[0];
    private int barColor = 0xFFB6873B, trackColor = 0x22000000, textColor = 0xFF746C61;

    V2BarChartView(Context context) {
        super(context);
        text.setTextSize(V2Ui.dp(context, 10f));
        text.setTextAlign(Paint.Align.CENTER);
        setMinimumHeight(V2Ui.dp(context, 128f));
    }

    void setData(long[] values, String[] captions, int bar, int track, int labelColor) {
        seconds = values == null ? new long[0] : values.clone();
        labels = captions == null ? new String[0] : captions.clone();
        barColor = bar;
        trackColor = track;
        textColor = labelColor;
        invalidate();
    }

    @Override protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        int count = Math.max(1, seconds.length);
        long max = 1;
        for (long value : seconds) max = Math.max(max, value);
        float width = getWidth(), height = getHeight();
        float labelHeight = V2Ui.dp(getContext(), 18f);
        float top = V2Ui.dp(getContext(), 8f);
        float chartBottom = height - labelHeight;
        float chartHeight = Math.max(1f, chartBottom - top);
        float gap = width * 0.025f;
        float barWidth = (width - gap * (count + 1)) / count;
        for (int i = 0; i < count; i++) {
            float left = gap + i * (barWidth + gap);
            float right = left + barWidth;
            paint.setColor(trackColor);
            canvas.drawRoundRect(new RectF(left, top, right, chartBottom),
                    barWidth * 0.35f, barWidth * 0.35f, paint);
            long value = i < seconds.length ? seconds[i] : 0;
            if (value > 0) {
                float barHeight = Math.max(V2Ui.dp(getContext(), 4f), chartHeight * value / max);
                paint.setColor(barColor);
                canvas.drawRoundRect(new RectF(left, chartBottom - barHeight, right, chartBottom),
                        barWidth * 0.35f, barWidth * 0.35f, paint);
            }
            if (i < labels.length) {
                text.setColor(textColor);
                canvas.drawText(labels[i], (left + right) / 2f, height - V2Ui.dp(getContext(), 4f), text);
            }
        }
    }
}
