// SPDX-License-Identifier: MIT
package org.exreader.host;

import android.content.Context;
import android.graphics.Color;
import android.graphics.drawable.GradientDrawable;
import android.view.View;
import android.widget.TextView;

/** Shared, dependency-free drawing helpers for the native EXReader 2.0 interface. */
final class V2Ui {
    private V2Ui() {}

    static int dp(Context context, float value) {
        return Math.round(value * context.getResources().getDisplayMetrics().density);
    }

    static int alpha(int color, int alpha) {
        return (color & 0x00FFFFFF) | (Math.max(0, Math.min(255, alpha)) << 24);
    }

    static int mix(int a, int b, float ratio) {
        float t = Math.max(0f, Math.min(1f, ratio));
        int ar = (a >> 16) & 255, ag = (a >> 8) & 255, ab = a & 255;
        int br = (b >> 16) & 255, bg = (b >> 8) & 255, bb = b & 255;
        return Color.rgb(Math.round(ar + (br - ar) * t),
                Math.round(ag + (bg - ag) * t), Math.round(ab + (bb - ab) * t));
    }

    static void rounded(View view, int background, int strokeColor, int strokeWidthDp, float radiusDp) {
        Context context = view.getContext();
        GradientDrawable drawable = new GradientDrawable();
        drawable.setColor(background);
        drawable.setCornerRadius(dp(context, radiusDp));
        if (strokeWidthDp > 0) drawable.setStroke(dp(context, strokeWidthDp), strokeColor);
        view.setBackground(drawable);
    }

    static void pill(TextView view, int background, int foreground, int strokeColor) {
        rounded(view, background, strokeColor, strokeColor == 0 ? 0 : 1, 20f);
        view.setTextColor(foreground);
        view.setGravity(android.view.Gravity.CENTER);
        view.setPadding(dp(view.getContext(), 14), 0, dp(view.getContext(), 14), 0);
        view.setMinHeight(dp(view.getContext(), 34));
        view.setClickable(true);
        view.setFocusable(true);
    }
}
