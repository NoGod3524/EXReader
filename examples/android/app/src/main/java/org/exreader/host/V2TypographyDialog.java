// SPDX-License-Identifier: MIT
package org.exreader.host;

import android.app.AlertDialog;
import android.content.Context;
import android.view.Gravity;
import android.view.View;
import android.widget.CheckBox;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.SeekBar;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.List;

/** Native typography, theme and fixed-page zoom editor backed by the shared client core. */
final class V2TypographyDialog {
    private static final int DIALOG_INK = 0xFF2B2722;
    private static final int DIALOG_MUTED = 0xFF746C61;
    interface Host {
        ExReader2Core.Settings currentSettings();
        boolean readerOpen();
        boolean readerFixed();
        boolean readerReflowThemeCapable();
        void applySettings(ExReader2Core.Settings next);
    }

    private final ExReader2Activity activity;
    private final Host host;
    private final ExReader2Core.Settings draft;
    private AlertDialog dialog;
    private TextView fontValue, lineValue, paragraphValue, marginValue, zoomValue, goalValue;
    private TextView themeSummary;

    V2TypographyDialog(ExReader2Activity activity, Host host) {
        this.activity = activity;
        this.host = host;
        this.draft = host.currentSettings().copy();
    }

    void show() {
        int pad = V2Ui.dp(activity, 18f);
        LinearLayout box = new LinearLayout(activity);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(pad, V2Ui.dp(activity, 6f), pad, V2Ui.dp(activity, 8f));

        themeSummary = new TextView(activity);
        themeSummary.setText("阅读主题");
        themeSummary.setTextColor(DIALOG_INK);
        themeSummary.setTextSize(14f);
        themeSummary.setPadding(0, 0, 0, V2Ui.dp(activity, 6f));
        box.addView(themeSummary);

        LinearLayout themes = new LinearLayout(activity);
        themes.setOrientation(LinearLayout.HORIZONTAL);
        themes.setGravity(Gravity.CENTER_VERTICAL);
        box.addView(themes);
        String[] names = {"纸感", "日间", "护眼", "夜间", "跟随系统"};
        List<TextView> chips = new ArrayList<>();
        Runnable refreshTheme = () -> {
            ExReader2Core.Palette now = ExReader2Core.palette(draft.theme, activity.systemDark() == 1);
            for (int i = 0; i < chips.size(); i++) {
                boolean active = i == draft.theme;
                TextView chip = chips.get(i);
                if (active) {
                    V2Ui.pill(chip, now.foreground, now.background, 0);
                } else {
                    V2Ui.pill(chip, V2Ui.alpha(DIALOG_INK, 20), DIALOG_INK, 0);
                }
            }
            themeSummary.setText("阅读主题 · 当前：" + names[Math.max(0, Math.min(names.length - 1, draft.theme))]);
        };
        for (int i = 0; i < names.length; i++) {
            final int theme = i;
            TextView chip = new TextView(activity);
            chip.setText(names[i]);
            chip.setTextSize(13f);
            chip.setContentDescription("主题：" + names[i]);
            chip.setTag(i);
            LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(0,
                    V2Ui.dp(activity, 36f), 1f);
            params.setMargins(V2Ui.dp(activity, 2f), 0, V2Ui.dp(activity, 2f), 0);
            themes.addView(chip, params);
            chip.setOnClickListener(v -> {
                draft.theme = theme;
                refreshTheme.run();
            });
            chips.add(chip);
        }

        CheckBox original = new CheckBox(activity);
        original.setText("流式书页保留原书配色");
        original.setTextColor(DIALOG_INK);
        original.setChecked(draft.originalColors);
        original.setOnCheckedChangeListener((button, checked) -> draft.originalColors = checked);
        box.addView(original);

        TextView note = new TextView(activity);
        note.setText("主题与字号用于 TXT / EPUB 等流式书页的真实重排；PDF、CBZ 固定版式保留原页配色，仅应用界面主题与缩放。");
        note.setTextSize(11f);
        note.setTextColor(DIALOG_MUTED);
        note.setPadding(0, 0, 0, V2Ui.dp(activity, 10f));
        box.addView(note);

        fontValue = new TextView(activity);
        SeekBar font = slider(box, "字号", fontValue, 12, 34, 2, draft.fontPoint,
                value -> {
                    draft.fontPoint = value;
                    fontValue.setText(value + " pt");
                });
        lineValue = new TextView(activity);
        slider(box, "行距", lineValue, 120, 240, 5, draft.linePercent, value -> {
            draft.linePercent = value;
            lineValue.setText(String.format(java.util.Locale.ROOT, "%.2f×", value / 100f));
        });
        paragraphValue = new TextView(activity);
        slider(box, "段距", paragraphValue, 0, 24, 1, draft.paragraphPoint, value -> {
            draft.paragraphPoint = value;
            paragraphValue.setText(value + " pt");
        });
        marginValue = new TextView(activity);
        slider(box, "页边距", marginValue, 16, 64, 1, draft.marginPoint, value -> {
            draft.marginPoint = value;
            marginValue.setText(value + " pt");
        });
        zoomValue = new TextView(activity);
        slider(box, "固定版式缩放", zoomValue, 50, 300, 5, draft.fixedZoomPercent, value -> {
            draft.fixedZoomPercent = value;
            zoomValue.setText(value + "%");
        });

        TextView directionLabel = new TextView(activity);
        directionLabel.setText("翻页方向");
        directionLabel.setTextColor(DIALOG_INK);
        directionLabel.setPadding(0, V2Ui.dp(activity, 8f), 0, V2Ui.dp(activity, 4f));
        box.addView(directionLabel);
        LinearLayout directions = new LinearLayout(activity);
        box.addView(directions);
        String[] directionNames = {"从左向右", "从右向左", "上下翻页"};
        List<TextView> directionChips = new ArrayList<>();
        Runnable refreshDirection = () -> {
            ExReader2Core.Palette now = ExReader2Core.palette(draft.theme, activity.systemDark() == 1);
            for (int i = 0; i < directionChips.size(); i++) {
                TextView chip = directionChips.get(i);
                if (i == draft.direction) V2Ui.pill(chip, now.foreground, now.background, 0);
                else V2Ui.pill(chip, V2Ui.alpha(DIALOG_INK, 20), DIALOG_INK, 0);
            }
        };
        for (int i = 0; i < directionNames.length; i++) {
            final int value = i;
            TextView chip = new TextView(activity);
            chip.setText(directionNames[i]);
            chip.setTextSize(13f);
            chip.setContentDescription("翻页方向：" + directionNames[i]);
            LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(0,
                    V2Ui.dp(activity, 36f), 1f);
            params.setMargins(V2Ui.dp(activity, 2f), 0, V2Ui.dp(activity, 2f), 0);
            directions.addView(chip, params);
            chip.setOnClickListener(v -> {
                draft.direction = value;
                refreshDirection.run();
            });
            directionChips.add(chip);
        }
        refreshDirection.run();

        CheckBox saveHistory = new CheckBox(activity);
        saveHistory.setText("保存阅读进度、书签与阅读统计");
        saveHistory.setTextColor(DIALOG_INK);
        saveHistory.setChecked(draft.saveHistory);
        saveHistory.setOnCheckedChangeListener((button, checked) -> draft.saveHistory = checked);
        saveHistory.setPadding(0, V2Ui.dp(activity, 8f), 0, 0);
        box.addView(saveHistory);
        refreshTheme.run();
        fontValue.setText(draft.fontPoint + " pt");
        lineValue.setText(String.format(java.util.Locale.ROOT, "%.2f×", draft.linePercent / 100f));
        paragraphValue.setText(draft.paragraphPoint + " pt");
        marginValue.setText(draft.marginPoint + " pt");
        zoomValue.setText(draft.fixedZoomPercent + "%");

        ScrollView scroll = new ScrollView(activity);
        scroll.addView(box);
        dialog = new AlertDialog.Builder(activity)
                .setTitle("排版与主题")
                .setView(scroll)
                .setPositiveButton("应用", null)
                .setNegativeButton("取消", null)
                .create();
        dialog.setOnShowListener(ignored -> {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setTextColor(DIALOG_INK);
            dialog.getButton(AlertDialog.BUTTON_NEGATIVE).setTextColor(DIALOG_MUTED);
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
                dialog.dismiss();
                host.applySettings(draft.copy());
            });
        });
        dialog.show();
    }

    private interface IntConsumer {
        void accept(int value);
    }

    private SeekBar slider(LinearLayout parent, String label, TextView valueLabel, int min, int max,
                           int step, int initial, IntConsumer changed) {
        LinearLayout header = new LinearLayout(activity);
        header.setGravity(Gravity.CENTER_VERTICAL);
        TextView title = new TextView(activity);
        title.setText(label);
        title.setTextSize(13f);
        title.setTextColor(DIALOG_INK);
        header.addView(title, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        valueLabel.setTextSize(13f);
        valueLabel.setTextColor(DIALOG_INK);
        valueLabel.setAlpha(0.78f);
        header.addView(valueLabel);
        LinearLayout.LayoutParams headerParams = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        headerParams.setMargins(0, V2Ui.dp(activity, 6f), 0, 0);
        parent.addView(header, headerParams);
        SeekBar bar = new SeekBar(activity);
        bar.setMax(max - min);
        bar.setProgress(Math.max(0, Math.min(max - min, initial - min)));
        bar.setContentDescription(label);
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, V2Ui.dp(activity, 34f));
        parent.addView(bar, params);
        Runnable report = () -> {
            int raw = min + bar.getProgress();
            int rounded = min + Math.round((raw - min) / (float) step) * step;
            rounded = Math.max(min, Math.min(max, rounded));
            changed.accept(rounded);
        };
        bar.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar seekBar, int progress, boolean fromUser) {
                if (fromUser) report.run();
            }
            @Override public void onStartTrackingTouch(SeekBar seekBar) { }
            @Override public void onStopTrackingTouch(SeekBar seekBar) { report.run(); }
        });
        return bar;
    }
}
