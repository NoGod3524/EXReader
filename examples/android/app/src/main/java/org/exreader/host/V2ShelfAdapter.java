// SPDX-License-Identifier: MIT
package org.exreader.host;

import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.BaseAdapter;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/** Cover-forward bookshelf cards driven by the shared C++ core's library state. */
final class V2ShelfAdapter extends BaseAdapter {
    interface Listener {
        void onOpenBook(ExReader2Core.Book book);
        void onBookLongPress(ExReader2Core.Book book);
    }

    private final Context context;
    private final Listener listener;
    private final List<ExReader2Core.Book> books = new ArrayList<>();
    private final Map<String, Bitmap> covers = new HashMap<>();
    private int surface = Color.WHITE, text = 0xFF2B2722, muted = 0xFF7A7165;
    private int border = 0xFFE7DFD1, accent = 0xFFB6873B, badge = 0xFF15545E;

    V2ShelfAdapter(Context context, Listener listener) {
        this.context = context;
        this.listener = listener;
    }

    void setBooks(List<ExReader2Core.Book> values) {
        books.clear();
        books.addAll(values);
        notifyDataSetChanged();
    }

    void setTheme(int surfaceColor, int textColor, int mutedColor, int borderColor,
                  int accentColor) {
        this.surface = surfaceColor;
        this.text = textColor;
        this.muted = mutedColor;
        this.border = borderColor;
        this.accent = accentColor;
        notifyDataSetChanged();
    }

    void setCover(String key, Bitmap bitmap) {
        if (bitmap == null) covers.remove(key);
        else covers.put(key, bitmap);
        notifyDataSetChanged();
    }

    @Override public int getCount() { return books.size(); }
    @Override public ExReader2Core.Book getItem(int position) { return books.get(position); }
    @Override public long getItemId(int position) { return position; }
    @Override public boolean hasStableIds() { return false; }

    @Override public View getView(int position, View recycled, ViewGroup parent) {
        Holder holder;
        if (recycled == null) {
            holder = create(parent);
            recycled = holder.root;
            recycled.setTag(holder);
        } else {
            holder = (Holder) recycled.getTag();
        }
        ExReader2Core.Book book = getItem(position);
        holder.root.setContentDescription(book.title + "，" + book.progressLabel());
        holder.title.setText(book.title);
        holder.title.setTextColor(text);
        holder.meta.setTextColor(muted);
        String author = book.author == null ? "" : book.author;
        holder.meta.setText((author.isEmpty() ? "本地书籍" : author) + " · "
                + book.format.toUpperCase(Locale.ROOT));
        holder.badge.setText(book.format.toUpperCase(Locale.ROOT));
        holder.badge.setTextColor(Color.WHITE);
        V2Ui.rounded(holder.badge, badge, 0, 0, 6f);
        holder.favorite.setVisibility(book.favorite ? View.VISIBLE : View.GONE);
        holder.progressText.setText(book.progressLabel());
        holder.progressText.setTextColor(muted);
        holder.progress.setProgressTintList(ColorStateList.valueOf(accent));
        holder.progress.setProgress(book.progressPermille);
        holder.progress.setVisibility(book.lastOpenedAt > 0 || book.progressPermille > 0
                ? View.VISIBLE : View.INVISIBLE);
        V2Ui.rounded(holder.card, surface, border, 1, 16f);
        Bitmap cover = covers.get(book.key);
        if (cover != null && !cover.isRecycled()) {
            holder.cover.setImageBitmap(cover);
            holder.cover.setVisibility(View.VISIBLE);
            holder.fallback.setVisibility(View.GONE);
        } else {
            holder.cover.setImageDrawable(null);
            holder.cover.setVisibility(View.GONE);
            holder.fallback.setVisibility(View.VISIBLE);
            holder.fallback.setText(initial(book.title));
            holder.fallback.setTextColor(coverInk(book.format));
            GradientDrawable background = new GradientDrawable(
                    GradientDrawable.Orientation.TL_BR,
                    new int[]{coverStart(book.format), coverEnd(book.format)});
            background.setCornerRadius(V2Ui.dp(context, 12f));
            holder.fallback.setBackground(background);
        }
        holder.root.setOnClickListener(v -> listener.onOpenBook(book));
        holder.root.setOnLongClickListener(v -> {
            listener.onBookLongPress(book);
            return true;
        });
        return recycled;
    }

    private static final class Holder {
        View root;
        LinearLayout card;
        FrameLayout coverBox;
        ImageView cover;
        TextView fallback, badge, favorite, title, meta, progressText;
        ProgressBar progress;
    }

    private Holder create(ViewGroup parent) {
        Holder holder = new Holder();
        Context context = parent.getContext();
        LinearLayout card = new LinearLayout(context);
        card.setOrientation(LinearLayout.VERTICAL);
        card.setPadding(V2Ui.dp(context, 8f), V2Ui.dp(context, 8f),
                V2Ui.dp(context, 8f), V2Ui.dp(context, 8f));
        card.setClickable(true);
        card.setFocusable(true);
        holder.card = card;
        holder.root = card;

        FrameLayout coverBox = new FrameLayout(context);
        int coverHeight = V2Ui.dp(context, 176f);
        card.addView(coverBox, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, coverHeight));
        holder.coverBox = coverBox;

        ImageView cover = new ImageView(context);
        cover.setScaleType(ImageView.ScaleType.CENTER_CROP);
        coverBox.addView(cover, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        holder.cover = cover;

        TextView fallback = new TextView(context);
        fallback.setGravity(Gravity.CENTER);
        fallback.setTextSize(34f);
        fallback.setTypeface(Typeface.create("serif", Typeface.BOLD));
        coverBox.addView(fallback, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        holder.fallback = fallback;

        TextView badge = new TextView(context);
        badge.setTextSize(10f);
        badge.setTypeface(Typeface.DEFAULT_BOLD);
        badge.setPadding(V2Ui.dp(context, 6f), V2Ui.dp(context, 2f),
                V2Ui.dp(context, 6f), V2Ui.dp(context, 2f));
        FrameLayout.LayoutParams badgeParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.START | Gravity.TOP);
        badgeParams.setMargins(V2Ui.dp(context, 7f), V2Ui.dp(context, 7f), 0, 0);
        coverBox.addView(badge, badgeParams);
        holder.badge = badge;

        TextView favorite = new TextView(context);
        favorite.setText("★");
        favorite.setTextSize(17f);
        favorite.setTextColor(0xFFF3C15C);
        favorite.setContentDescription("已收藏");
        FrameLayout.LayoutParams favParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.END | Gravity.TOP);
        favParams.setMargins(0, V2Ui.dp(context, 5f), V2Ui.dp(context, 7f), 0);
        coverBox.addView(favorite, favParams);
        holder.favorite = favorite;

        TextView title = new TextView(context);
        title.setTextSize(14f);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        title.setMaxLines(2);
        title.setEllipsize(TextUtils.TruncateAt.END);
        title.setLineSpacing(0f, 0.95f);
        LinearLayout.LayoutParams titleParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        titleParams.setMargins(0, V2Ui.dp(context, 8f), 0, 0);
        card.addView(title, titleParams);
        holder.title = title;

        TextView meta = new TextView(context);
        meta.setTextSize(11f);
        meta.setMaxLines(1);
        meta.setEllipsize(TextUtils.TruncateAt.END);
        card.addView(meta);
        holder.meta = meta;

        ProgressBar progress = new ProgressBar(context, null,
                android.R.attr.progressBarStyleHorizontal);
        progress.setMax(1000);
        LinearLayout.LayoutParams progressParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, V2Ui.dp(context, 4f));
        progressParams.setMargins(0, V2Ui.dp(context, 6f), 0, 0);
        card.addView(progress, progressParams);
        holder.progress = progress;

        TextView progressText = new TextView(context);
        progressText.setTextSize(10f);
        LinearLayout.LayoutParams statusParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        statusParams.setMargins(0, V2Ui.dp(context, 3f), 0, 0);
        card.addView(progressText, statusParams);
        holder.progressText = progressText;
        return holder;
    }

    private static String initial(String title) {
        if (title == null || title.isEmpty()) return "书";
        int cp = title.codePointAt(0);
        return new String(Character.toChars(cp)).toUpperCase(Locale.ROOT);
    }

    private static int coverStart(String format) {
        switch (format) {
            case "pdf": return 0xFFB65B4B;
            case "epub": return 0xFF2D6E6B;
            case "cbz": return 0xFF6B5AA6;
            case "txt": return 0xFF7B6C55;
            default: return 0xFF35617A;
        }
    }

    private static int coverEnd(String format) {
        switch (format) {
            case "pdf": return 0xFF8A3E33;
            case "epub": return 0xFF17494A;
            case "cbz": return 0xFF493B80;
            case "txt": return 0xFF5B4F3D;
            default: return 0xFF213F52;
        }
    }

    private static int coverInk(String format) {
        return 0xFFF8F2E4;
    }
}
