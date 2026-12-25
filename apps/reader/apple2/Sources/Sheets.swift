// SPDX-License-Identifier: MIT
import Foundation
import SwiftUI
import CoreGraphics
import CReaderProduct
#if os(iOS)
import UIKit
#else
import AppKit
#endif

struct SheetSection<Content: View>: View {
    let title: String
    let content: Content

    init(_ title: String, @ViewBuilder content: () -> Content) {
        self.title = title
        self.content = content()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title).font(.headline)
            content
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 14).fill(Color.primary.opacity(0.05)))
    }
}

func copyToPasteboard(_ value: String) {
#if os(iOS)
    UIPasteboard.general.string = value
#else
    NSPasteboard.general.clearContents()
    NSPasteboard.general.setString(value, forType: .string)
#endif
}

// MARK: - Selection and annotation

struct SelectionSheet: View {
    @ObservedObject var reader: ReaderModel
    let context: ReaderSelectionContext
    @Environment(\.presentationMode) private var presentation
    @State private var selection = NSRange(location: 0, length: 0)
    @State private var lastRange = NSRange(location: 0, length: 0)
    @State private var quote = ""
    @State private var note = ""
    @State private var kind = AnnotationKind.highlight
    @State private var color = 0
    @State private var quoteRedacted = false
    @State private var hint = "长按或用方向键选择文字"
    @State private var saving = false

    private var page: NSString { context.text as NSString }
    private var contextIsCurrent: Bool { reader.frame?.selection == context }

    var body: some View {
        ScrollView {
            VStack(spacing: 12) {
                HStack {
                    Text("选择文字并添加标注").font(.headline)
                    Spacer()
                    Button("关闭") { presentation.wrappedValue.dismiss() }
                }
                SelectableText(text: context.text, revision: context.revision, selection: $selection)
                    .frame(height: 210)
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.secondary.opacity(0.32)))
                    .disabled(!contextIsCurrent || reader.busy)
                ScrollView {
                    Text(quote.isEmpty ? "尚未选择文字" : "“\(quote)”")
                        .font(.callout)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .lineLimit(nil)
                }
                .frame(maxHeight: 72)
                Picker("标注类型", selection: $kind) {
                    Text("高亮").tag(AnnotationKind.highlight)
                    Text("笔记").tag(AnnotationKind.note)
                }
                .pickerStyle(.segmented)
                HStack(spacing: 12) {
                    ForEach(0..<5, id: \.self) { index in
                        Button {
                            color = index
                        } label: {
                            Circle()
                                .fill(CoreAnnotationColor.color(index))
                                .frame(width: 30, height: 30)
                                .overlay(Circle().stroke(color == index ? Color.primary : Color.clear, lineWidth: 2.5))
                                .frame(width: 40, height: 40)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(Text(CoreAnnotationColor.name(index)))
                    }
                    Spacer()
                }
                TextField("添加笔记（可选）", text: $note)
                    .textFieldStyle(.roundedBorder)
                Toggle("受限摘录脱敏（不保存/同步原文）", isOn: $quoteRedacted)
                    .font(.caption)
                Text(hint).font(.caption2).foregroundColor(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                HStack(spacing: 10) {
                    Button("全选") {
                        selection = NSRange(location: 0, length: page.length)
                    }
                    .buttonStyle(.bordered)
                    .disabled(!contextIsCurrent)
                    Button("复制") { copySelection() }
                        .buttonStyle(.bordered)
                        .disabled(selectedText().isEmpty)
                    Spacer()
                    Button("保存标注") { saveSelection() }
                        .buttonStyle(.borderedProminent)
                        .tint(EXRDesign.accent)
                        .disabled(!contextIsCurrent || reader.busy || saving || selectedText().isEmpty)
                }
            }
            .padding(18)
        }
        .frame(minWidth: 320, minHeight: 320)
        .onChange(of: selection) { _ in refreshQuote() }
        .onChange(of: reader.frame?.selection) { value in
            if value != context {
                hint = "页面已变化，请关闭后重新选择文字"
                selection = NSRange(location: 0, length: 0)
            }
        }
        .onAppear { refreshQuote() }
    }

    private func validated(_ range: NSRange) -> NSRange {
        guard contextIsCurrent, hostSelectionUTF8Range(range, in: context.text) != nil else {
            return NSRange(location: 0, length: 0)
        }
        return range
    }

    private func effectiveRange() -> NSRange {
        let current = validated(selection)
        if current.length > 0 { return current }
        return validated(lastRange)
    }

    private func selectedText() -> String {
        let range = effectiveRange()
        guard range.length > 0 else { return "" }
        return page.substring(with: range)
    }

    private func refreshQuote() {
        let current = validated(selection)
        if current.length > 0 { lastRange = current }
        quote = selectedText()
    }

    private func copySelection() {
        let value = selectedText()
        guard !value.isEmpty else {
            hint = "请先选择文字"
            return
        }
        copyToPasteboard(value)
        hint = "已复制 \(value.utf8.count) 字节"
    }

    private func saveSelection() {
        guard contextIsCurrent,
              let bytes = hostSelectionUTF8Range(effectiveRange(), in: context.text),
              !selectedText().isEmpty else {
            hint = "请先选择有效的文字范围"
            return
        }
        let chosen = selectedText()
        let absoluteStart = context.baseOffset + bytes.lowerBound
        let absoluteEnd = context.baseOffset + bytes.upperBound
        saving = true
        hint = "正在保存…"
        reader.saveAnnotation(kind: kind, color: color, note: note,
                              quote: quoteRedacted ? "" : chosen,
                              start: absoluteStart, end: absoluteEnd, context: context,
                              quoteRedacted: quoteRedacted) { result in
            saving = false
            switch result {
            case .success:
                hint = "已保存\(kind.title)"
                presentation.wrappedValue.dismiss()
            case .failure(let error):
                hint = describeError(error)
            }
        }
    }
}

struct EditAnnotationSheet: View {
    @ObservedObject var reader: ReaderModel
    let annotation: CoreAnnotation
    @Environment(\.presentationMode) private var presentation
    @State private var note: String
    @State private var color: Int
    @State private var failure = ""

    init(reader: ReaderModel, annotation: CoreAnnotation) {
        self.reader = reader
        self.annotation = annotation
        _note = State(initialValue: annotation.note)
        _color = State(initialValue: annotation.color)
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Text("编辑\(annotation.kindTitle)").font(.headline)
                    Spacer()
                    Button("关闭") { presentation.wrappedValue.dismiss() }
                }
                if annotation.isQuoteRedacted {
                    Text("已脱敏摘录（受限复制保护，原文不保存也不同步）")
                        .font(.caption).foregroundColor(.secondary)
                } else if !annotation.quote.isEmpty {
                    Text("“\(annotation.quote)”").font(.callout).foregroundColor(.secondary).lineLimit(3)
                }
                HStack(spacing: 12) {
                    ForEach(0..<5, id: \.self) { index in
                        Button { color = index } label: {
                            Circle().fill(CoreAnnotationColor.color(index)).frame(width: 28, height: 28)
                                .overlay(Circle().stroke(color == index ? Color.primary : Color.clear, lineWidth: 2))
                                .frame(width: 38, height: 38)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(Text(CoreAnnotationColor.name(index)))
                    }
                }
                Text("笔记内容").font(.subheadline).foregroundColor(.secondary)
                TextEditor(text: $note)
                    .frame(height: 120)
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.secondary.opacity(0.3)))
                if !failure.isEmpty {
                    Text(failure).font(.caption).foregroundColor(.red)
                }
                HStack {
                    Spacer()
                    Button("取消") { presentation.wrappedValue.dismiss() }
                    Button("保存") {
                        reader.updateAnnotation(annotation, color: color, note: note) { result in
                            switch result {
                            case .success: presentation.wrappedValue.dismiss()
                            case .failure(let error): failure = describeError(error)
                            }
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(EXRDesign.accent)
                    .disabled(reader.busy)
                }
            }
            .padding(18)
        }
        .frame(minWidth: 320, idealWidth: 440)
    }
}

struct NotesSheet: View {
    @ObservedObject var model: AppModel
    @ObservedObject var reader: ReaderModel
    let bookKey: String
    @Environment(\.presentationMode) private var presentation
    @State private var editing: CoreAnnotation?
    @State private var redacting: CoreAnnotation?

    private var notes: [CoreAnnotation] { model.annotations(for: bookKey) }
    private var bookTitle: String { model.book(for: bookKey)?.displayTitle ?? "未命名书籍" }

    var body: some View {
        VStack(spacing: 10) {
            HStack {
                Text("书签与标注（\(notes.count)）").font(.headline)
                Spacer()
                Button("关闭") { presentation.wrappedValue.dismiss() }
            }
            if notes.isEmpty {
                VStack(spacing: 8) {
                    Image(systemName: "bookmark").font(.system(size: 30)).foregroundColor(.secondary)
                    Text("还没有书签或标注").font(.subheadline.weight(.semibold))
                    Text("阅读时点击“书签”保存位置，或点击“选文”选择文字后添加五色高亮与笔记。")
                        .font(.caption).foregroundColor(.secondary).multilineTextAlignment(.center)
                }
                .padding(24)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVStack(spacing: 8) {
                        ForEach(notes) { item in annotationRow(item) }
                    }
                    .padding(.horizontal, 2)
                }
            }
            HStack(spacing: 8) {
                Button("导出 Markdown") {
                    dismissAndRun {
                        model.exportAnnotations(bookKey: bookKey, title: bookTitle, format: "md")
                    }
                }
                .buttonStyle(.bordered)
                .disabled(notes.isEmpty)
                Button("导出 JSON") {
                    dismissAndRun {
                        model.exportAnnotations(bookKey: bookKey, title: bookTitle, format: "json")
                    }
                }
                .buttonStyle(.bordered)
                .disabled(notes.isEmpty)
                Spacer()
            }
            Text("标注保存于共享 C++20 产品核心；导出文件可用于迁移和备份。")
                .font(.caption2).foregroundColor(.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(18)
        .frame(minWidth: 320, minHeight: 320)
        .sheet(item: $editing) { item in
            EditAnnotationSheet(reader: reader, annotation: item)
        }
        .alert(item: $redacting) { item in
            Alert(title: Text("脱敏此摘录？"),
                  message: Text("脱敏为单向操作：将清空原文摘录与上下文并阻止同步传播，仅保留位置与笔记内容。"),
                  primaryButton: .destructive(Text("脱敏")) {
                      reader.redactAnnotation(item)
                  },
                  secondaryButton: .cancel(Text("取消")))
        }
    }

    private func annotationRow(_ item: CoreAnnotation) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Circle().fill(CoreAnnotationColor.color(item.color)).frame(width: 10, height: 10)
                Text(item.kindTitle).font(.caption.weight(.semibold)).foregroundColor(EXRDesign.accent)
                Text(item.pageLabelText).font(.caption).foregroundColor(.secondary)
                if item.isQuoteRedacted {
                    Text("已脱敏").font(.caption2.weight(.semibold))
                        .padding(.horizontal, 6).padding(.vertical, 2)
                        .background(Capsule().fill(Color.orange.opacity(0.18)))
                        .foregroundColor(.orange)
                }
                Spacer()
            }
            if item.isQuoteRedacted {
                Text("（已脱敏摘录，受限复制保护）")
                    .font(.caption).foregroundColor(.secondary)
            } else if !item.quote.isEmpty {
                Text(item.quote).font(.callout).lineLimit(3)
            }
            if !item.note.isEmpty {
                Text(item.note).font(.caption).foregroundColor(.secondary).lineLimit(4)
            }
            HStack(spacing: 8) {
                Button("定位") {
                    reader.jumpToAnnotation(item) { result in
                        if case .success = result { presentation.wrappedValue.dismiss() }
                    }
                }
                .buttonStyle(.bordered)
                if item.kind != AnnotationKind.bookmark.rawValue {
                    Button("编辑") { editing = item }.buttonStyle(.bordered)
                    if !item.isQuoteRedacted {
                        Button("脱敏") { redacting = item }.buttonStyle(.bordered)
                    }
                }
                Button("删除") { reader.deleteAnnotation(item) }.buttonStyle(.bordered)
                Spacer()
            }
            .font(.caption)
            .disabled(reader.busy)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 10).fill(Color.primary.opacity(0.05)))
    }

    private func dismissAndRun(_ action: @escaping () -> Void) {
        presentation.wrappedValue.dismiss()
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) { action() }
    }
}

// MARK: - Search and navigation

struct SearchSheet: View {
    @ObservedObject var model: AppModel
    @ObservedObject var reader: ReaderModel
    @Environment(\.presentationMode) private var presentation
    @FocusState private var focused: Bool

    var body: some View {
        VStack(spacing: 12) {
            HStack {
                Text("书内查找").font(.headline)
                Spacer()
                Button("关闭") {
                    reader.searchQueryChanged()
                    presentation.wrappedValue.dismiss()
                }
            }
            HStack(spacing: 8) {
                TextField("查找文字（区分大小写）", text: $reader.searchQuery)
                    .textFieldStyle(.roundedBorder)
                    .focused($focused)
                    .onSubmit { reader.findInBook() }
                Button("查找") { reader.findInBook() }
                    .buttonStyle(.borderedProminent)
                    .tint(EXRDesign.accent)
                    .disabled(reader.searchRunning || reader.searchQuery.isEmpty || reader.busy)
            }
            HStack {
                Text(reader.searchStatus).font(.caption).foregroundColor(.secondary)
                Spacer()
                if reader.searchRunning {
                    Button("取消") { reader.cancelWork() }.buttonStyle(.bordered)
                } else if !reader.searchComplete && !reader.searchHits.isEmpty {
                    Button("下一批") { reader.findInBook(restart: false) }
                        .buttonStyle(.bordered)
                        .disabled(reader.busy)
                }
            }
            if reader.searchHits.isEmpty {
                Text(reader.searchRunning ? "正在逐页查找…" : "输入文字后点击“查找”，结果会列出上下文并支持精确跳转。")
                    .font(.subheadline).foregroundColor(.secondary)
                    .multilineTextAlignment(.center)
                    .padding(24)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                List(reader.searchHits) { hit in
                    Button {
                        reader.selectSearchHit(hit) { result in
                            if case .success = result { presentation.wrappedValue.dismiss() }
                        }
                    } label: {
                        VStack(alignment: .leading, spacing: 4) {
                            Text(hit.quote).lineLimit(3).multilineTextAlignment(.leading)
                            Text(hit.detail).font(.caption).foregroundColor(.secondary)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.vertical, 4)
                    }
                    .buttonStyle(.plain)
                    .disabled(reader.searchRunning || reader.busy)
                }
            }
        }
        .padding(18)
        .frame(minWidth: 320, minHeight: 300)
        .onChange(of: reader.searchQuery) { _ in reader.searchQueryChanged() }
        .onAppear { focused = true }
    }
}

struct NavigationSheet: View {
    @ObservedObject var reader: ReaderModel
    @Environment(\.presentationMode) private var presentation

    var body: some View {
        VStack(spacing: 10) {
            HStack {
                Text("目录").font(.headline)
                Spacer()
                Button("关闭") { presentation.wrappedValue.dismiss() }
            }
            HStack(spacing: 8) {
                if reader.canNavigateUp {
                    Button("上一级") { reader.navigationBack() }.buttonStyle(.bordered)
                }
                if reader.navHasPrev {
                    Button("上一批") { reader.loadPreviousNavigationBatch() }.buttonStyle(.bordered)
                }
                if reader.navHasNext {
                    Button("下一批") { reader.loadNextNavigationBatch() }.buttonStyle(.bordered)
                }
                if reader.navRunning {
                    Button("取消") { reader.cancelWork() }.buttonStyle(.bordered)
                }
                Spacer()
            }
            Text(reader.navStatus).font(.caption).foregroundColor(.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let pending = reader.navPending {
                VStack(alignment: .leading, spacing: 8) {
                    Text("请确认目录目标").font(.subheadline.weight(.semibold))
                    if pending.resolution.status == READER_NAVIGATION_AMBIGUOUS {
                        ForEach(pending.resolution.candidates, id: \.self) { part in
                            Button("打开第 \(part + 1) 章") {
                                reader.selectNavigation(row: pending.row, explicitPart: part,
                                                        acceptPart: false, cfi: pending.cfi) { result in
                                    if case .success = result, reader.navPending == nil {
                                        presentation.wrappedValue.dismiss()
                                    }
                                }
                            }
                            .buttonStyle(.bordered)
                        }
                    } else {
                        Button("打开本章开头") {
                            reader.selectNavigation(row: pending.row,
                                                    explicitPart: pending.resolution.target.part,
                                                    acceptPart: true, cfi: pending.cfi) { result in
                                if case .success = result, reader.navPending == nil {
                                    presentation.wrappedValue.dismiss()
                                }
                            }
                        }
                        .buttonStyle(.bordered)
                    }
                    Button("保留当前页面") {
                        reader.navPending = nil
                        reader.navStatus = "已保留当前页面"
                    }
                    .buttonStyle(.bordered)
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: 10).fill(Color.orange.opacity(0.12)))
            }
            if reader.navRows.isEmpty {
                Text(reader.navRunning ? "正在读取目录…" : "本书没有可显示的目录项")
                    .font(.subheadline).foregroundColor(.secondary)
                    .padding(24)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                List(reader.navRows) { row in
                    HStack(spacing: 8) {
                        Button(row.label.isEmpty ? "未命名目录项" : row.label) {
                            reader.selectNavigation(row: row.index) { result in
                                if case .success = result, reader.navPending == nil {
                                    presentation.wrappedValue.dismiss()
                                }
                            }
                        }
                        .buttonStyle(.plain)
                        .disabled(reader.navRunning)
                        Spacer()
                        if row.children > 0 {
                            Button("子目录") { reader.openNavigationChildren(row: row) }
                                .buttonStyle(.bordered)
                                .disabled(reader.navRunning)
                        }
                    }
                    .padding(.vertical, 2)
                }
            }
            Button("重新读取目录") { reader.prepareNavigation() }
                .buttonStyle(.bordered)
                .disabled(reader.navRunning)
        }
        .padding(18)
        .frame(minWidth: 320, minHeight: 320)
    }
}

// MARK: - Settings

struct SettingsSheet: View {
    @ObservedObject var model: AppModel
    @Environment(\.presentationMode) private var presentation
    @State private var draft: CoreSettings
    @State private var failure = ""
    @State private var applied = false

    init(model: AppModel) {
        self.model = model
        _draft = State(initialValue: model.settings)
    }

    private func intBinding(_ keyPath: WritableKeyPath<CoreSettings, Int>) -> Binding<Double> {
        Binding(get: { Double(draft[keyPath: keyPath]) },
                set: { draft[keyPath: keyPath] = Int($0.rounded()) })
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text("阅读与排版设置").font(.headline)
                Spacer()
                Button("关闭") { presentation.wrappedValue.dismiss() }
            }
            .padding(.horizontal, 18)
            .padding(.top, 16)
            .padding(.bottom, 8)
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    SheetSection("排版与主题") {
                        VStack(alignment: .leading, spacing: 12) {
                            Text("主题").font(.subheadline.weight(.semibold))
                            ForEach(ReaderTheme.allCases) { theme in
                                let palette = ResolvedTheme.resolve(preset: theme.rawValue, systemDark: model.systemDark)
                                Button {
                                    draft.theme = theme.rawValue
                                } label: {
                                    HStack(spacing: 10) {
                                        Circle().fill(exrColor(palette.background))
                                            .frame(width: 24, height: 24)
                                            .overlay(Circle().stroke(exrColor(palette.foreground).opacity(0.8), lineWidth: 2))
                                        VStack(alignment: .leading, spacing: 1) {
                                            Text(theme.title).font(.subheadline.weight(.semibold))
                                            Text(theme.detail).font(.caption2).foregroundColor(.secondary)
                                        }
                                        Spacer()
                                        if draft.theme == theme.rawValue {
                                            Image(systemName: "checkmark.circle.fill").foregroundColor(EXRDesign.accent)
                                        }
                                    }
                                    .padding(8)
                                    .background(RoundedRectangle(cornerRadius: 10).fill(draft.theme == theme.rawValue ? EXRDesign.accentSoft : Color.clear))
                                }
                                .buttonStyle(.plain)
                            }
                            Toggle("保留原书配色（仅流式排版）", isOn: $draft.originalColors)
                            if model.systemDark && draft.theme == ReaderTheme.system.rawValue {
                                Text("当前跟随系统：深色").font(.caption2).foregroundColor(.secondary)
                            }
                        }
                        settingSlider("字号", value: intBinding(\.fontPoint), range: 12...34, suffix: "pt")
                        settingSlider("行距", value: intBinding(\.linePercent), range: 120...240, suffix: "%")
                        settingSlider("段落间距", value: intBinding(\.paragraphPoint), range: 0...24, suffix: "pt")
                        settingSlider("页边距", value: intBinding(\.marginPoint), range: 16...64, suffix: "pt")
                        Picker("翻页方向", selection: $draft.direction) {
                            Text("从左到右").tag(0)
                            Text("从右到左").tag(1)
                        }
                        .pickerStyle(.segmented)
                        Text("流式排版支持从左到右和从右到左；竖排书写暂未提供。")
                            .font(.caption2).foregroundColor(.secondary)
                    }
                    SheetSection("固定版式与漫画") {
                        settingSlider("固定版式缩放", value: intBinding(\.fixedZoomPercent), range: 50...300, suffix: "%")
                        Picker("漫画版式", selection: $draft.comicLayout) {
                            Text("单页").tag(0)
                            Text("双页跨页").tag(1)
                        }
                        .pickerStyle(.segmented)
                        Toggle("日式从右到左翻页", isOn: $draft.comicRtl)
                        Toggle("封面单独显示", isOn: $draft.comicCoverAlone)
                        Toggle("自动裁掉漫画白边", isOn: $draft.comicAutoCrop)
                        if draft.comicAutoCrop {
                            Toggle("显示原图对照（不裁边）", isOn: $draft.comicShowOriginal)
                            settingSlider("裁边安全边距", value: intBinding(\.comicSafetyPermille), range: 0...80, suffix: "‰")
                        }
                        Text("跨页与裁边决策由共享 C++20 产品核心计算；PDF/CBZ/PPT/PPTX 固定版式保留原书色彩，PPT/PPTX 同样应用固定版式缩放。")
                            .font(.caption2).foregroundColor(.secondary)
                    }
                    SheetSection("阅读与统计") {
                        Toggle("保存阅读进度与阅读统计", isOn: $draft.saveHistory)
                        settingSlider("每日阅读目标", value: intBinding(\.dailyGoalMinutes), range: 5...600, suffix: "分钟")
                    }
                    if !failure.isEmpty {
                        Text(failure).font(.caption).foregroundColor(.red)
                    } else if applied {
                        Text("设置已应用").font(.caption).foregroundColor(EXRDesign.accent)
                    }
                }
                .padding(.horizontal, 18)
                .padding(.bottom, 14)
            }
            HStack(spacing: 10) {
                Button("恢复默认") {
                    draft = CoreSettings.defaults
                    failure = ""
                    applied = false
                }
                .buttonStyle(.bordered)
                Spacer()
                Button("取消") { presentation.wrappedValue.dismiss() }
                    .buttonStyle(.bordered)
                Button("应用设置") {
                    failure = ""
                    applied = false
                    model.updateSettings(draft) { result in
                        switch result {
                        case .success(let saved):
                            draft = saved
                            applied = true
                            presentation.wrappedValue.dismiss()
                        case .failure(let error):
                            failure = describeError(error)
                        }
                    }
                }
                .buttonStyle(.borderedProminent)
                .tint(EXRDesign.accent)
                .disabled(model.busy || draft == model.settings)
            }
            .padding(.horizontal, 18)
            .padding(.vertical, 12)
            .background(Color.primary.opacity(0.04))
        }
        .frame(minWidth: 320, idealWidth: 520, minHeight: 320, idealHeight: 680)
    }

    private func settingSlider(_ title: String, value: Binding<Double>, range: ClosedRange<Double>, suffix: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(title).font(.subheadline)
                Spacer()
                Text("\(Int(value.wrappedValue.rounded()))\(suffix)")
                    .font(.caption.monospacedDigit())
                    .foregroundColor(.secondary)
            }
            Slider(value: value, in: range, step: 1)
        }
    }
}

// MARK: - Statistics

struct StatCard: View {
    let title: String
    let value: String
    let detail: String

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(.caption).foregroundColor(.secondary)
            Text(value).font(.title3.weight(.bold)).foregroundColor(.primary)
            Text(detail).font(.caption2).foregroundColor(.secondary).lineLimit(2)
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 13).fill(Color.primary.opacity(0.05)))
    }
}

struct StatsSheet: View {
    @ObservedObject var model: AppModel
    @Environment(\.presentationMode) private var presentation
    @State private var goalMinutes: Double
    @State private var confirmClear = false

    init(model: AppModel) {
        self.model = model
        _goalMinutes = State(initialValue: Double(model.settings.dailyGoalMinutes))
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text("阅读统计").font(.title3.bold())
                Spacer()
                Button("关闭") { presentation.wrappedValue.dismiss() }
            }
            .padding(.horizontal, 18).padding(.top, 16).padding(.bottom, 8)
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    if let report = model.statsReport {
                        reportContent(report)
                    } else {
                        HStack(spacing: 10) {
                            ProgressView()
                            Text("正在读取阅读统计…").foregroundColor(.secondary)
                        }
                        .padding(24)
                    }
                    SheetSection("每日目标") {
                        HStack {
                            Slider(value: $goalMinutes, in: 5...600, step: 5)
                            Text("\(Int(goalMinutes.rounded())) 分钟")
                                .font(.caption.monospacedDigit())
                                .frame(minWidth: 66, alignment: .trailing)
                        }
                        Button("更新目标与导出") {
                            model.updateGoal(minutes: Int(goalMinutes.rounded()))
                        }
                        .buttonStyle(.bordered)
                        .disabled(Int(goalMinutes.rounded()) == model.settings.dailyGoalMinutes)
                        HStack(spacing: 10) {
                            Button("导出 Markdown") {
                                dismissAndRun { model.exportStats(format: "md") }
                            }
                                .buttonStyle(.bordered)
                            Button("导出 JSON") {
                                dismissAndRun { model.exportStats(format: "json") }
                            }
                                .buttonStyle(.bordered)
                            Spacer()
                            Button("清空统计") { confirmClear = true }
                                .buttonStyle(.bordered)
                        }
                    }
                    Text("统计只记录聚合阅读时长、翻页次数、连续天数与书目进度，不保存正文、批注、搜索词或本机路径。")
                        .font(.caption2).foregroundColor(.secondary)
                }
                .padding(.horizontal, 18)
                .padding(.bottom, 16)
            }
        }
        .frame(minWidth: 320, idealWidth: 560, minHeight: 320, idealHeight: 700)
        .onAppear {
            model.loadStatsReport()
            goalMinutes = Double(model.settings.dailyGoalMinutes)
        }
        .alert(isPresented: $confirmClear) {
            Alert(title: Text("清空阅读统计？"),
                  message: Text("将删除本机全部聚合阅读统计，无法撤销；书籍、进度与批注不受影响。"),
                  primaryButton: .destructive(Text("清空")) { model.clearStats() },
                  secondaryButton: .cancel(Text("取消")))
        }
    }

    @ViewBuilder
    private func reportContent(_ report: CoreStatsReport) -> some View {
        let summary = report.summary
        let goalSeconds = max(60, report.dailyGoalMinutes * 60)
        let goalProgress = min(1.0, Double(summary.todaySeconds) / Double(goalSeconds))
        VStack(alignment: .leading, spacing: 12) {
            let cards = [
                StatCard(title: "今日阅读", value: durationText(summary.todaySeconds),
                         detail: "今日翻页 \(summary.todayPageTurns) 次 · 目标 \(Int(goalProgress * 100))%"),
                StatCard(title: "累计阅读", value: durationText(summary.totalSeconds),
                         detail: "累计翻页 \(summary.totalPageTurns) 次"),
                StatCard(title: "最近 7 天", value: durationText(summary.weekSeconds),
                         detail: "有阅读记录 \(summary.activeDays) 天"),
                StatCard(title: "连续阅读", value: "\(summary.currentStreak) 天",
                         detail: "最长连续 \(summary.longestStreak) 天 · 达标 \(summary.goalDays) 天")
            ]
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 140), spacing: 10)], spacing: 10) {
                ForEach(0..<cards.count, id: \.self) { index in cards[index] }
            }
            SheetSection("今日目标") {
                ProgressView(value: goalProgress)
                    .tint(EXRDesign.accent)
                Text("\(durationText(summary.todaySeconds)) / \(report.dailyGoalMinutes) 分钟 · 达标连续 \(summary.goalStreak) 天")
                    .font(.caption).foregroundColor(.secondary)
            }
            SheetSection("最近 7 天") {
                let recent = Array(report.days.suffix(7))
                let peak = max(60, recent.map { $0.seconds }.max() ?? 0)
                HStack(alignment: .bottom, spacing: 10) {
                    ForEach(recent) { day in
                        VStack(spacing: 4) {
                            Text(day.seconds > 0 ? "\(max(1, day.seconds / 60))m" : " ")
                                .font(.caption2).foregroundColor(.secondary)
                            RoundedRectangle(cornerRadius: 4)
                                .fill(day.seconds > 0 ? EXRDesign.accent : Color.primary.opacity(0.12))
                                .frame(height: max(4, CGFloat(day.seconds) / CGFloat(peak) * 86))
                            Text(String(day.date.suffix(5)))
                                .font(.caption2).foregroundColor(.secondary)
                        }
                        .frame(maxWidth: .infinity)
                    }
                }
                .frame(height: 128, alignment: .bottom)
            }
            if !report.books.isEmpty {
                SheetSection("书籍阅读排行") {
                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(Array(report.books.prefix(8))) { item in
                            HStack(spacing: 8) {
                                VStack(alignment: .leading, spacing: 1) {
                                    Text(item.title).font(.subheadline.weight(.medium)).lineLimit(1)
                                    Text("\(formatDisplayName(item.format)) · \(item.pageTurns) 次翻页 · \(item.progressPermille / 10)%")
                                        .font(.caption2).foregroundColor(.secondary)
                                }
                                Spacer()
                                Text(durationText(item.seconds)).font(.caption).foregroundColor(EXRDesign.accent)
                            }
                        }
                    }
                }
            }
        }
    }

    private func dismissAndRun(_ action: @escaping () -> Void) {
        presentation.wrappedValue.dismiss()
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) { action() }
    }
}

// MARK: - Cross-Device Reading Sync (portable-sync2) & Separate Legacy Cloud Sharing

struct SyncSheet: View {
    @ObservedObject var model: AppModel
    @Environment(\.presentationMode) private var presentation
    @State private var davUrl = ""
    @State private var davUsername = ""
    @State private var davPassword = ""
    @State private var davRemember = true
    @State private var syncConsent = false
    @State private var showDavForm = false
    @State private var confirmDisconnect = false
    @State private var davFormError = ""

    @State private var showLegacySection = false
    @State private var legacyRoot = ""
    @State private var legacyUsername = ""
    @State private var legacyPassword = ""
    @State private var legacyRemember = true
    @State private var legacyConsent = false
    @State private var legacyFailure = ""
    @State private var showLegacyForm = false

    private var st: PortableSyncStatus { model.portableSyncStatus }

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text("跨设备同步").font(.title3.bold())
                Spacer()
                Button("关闭") { presentation.wrappedValue.dismiss() }
                    .frame(minWidth: 44, minHeight: 44)
                    .accessibilityLabel(Text("关闭同步设置"))
            }
            .padding(.horizontal, 18).padding(.top, 12).padding(.bottom, 6)
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    readingSyncStatusSection
                    if showDavForm {
                        readingSyncDavForm
                    }
                    offlineSnapshotSection
                    if !st.conflicts.isEmpty {
                        conflictsSection
                    }
                    legacyCloudSection
                }
                .padding(.horizontal, 18).padding(.bottom, 18)
            }
        }
        .frame(minWidth: 320, idealWidth: 540, minHeight: 360, idealHeight: 700)
        .onAppear {
            model.refreshPortableSyncStatus()
            syncConsent = model.portableSyncStatus.enabled
            davUrl = model.portableSyncStatus.webdavUrl
            davUsername = model.portableSyncStatus.username
        }
        .alert(isPresented: $confirmDisconnect) {
            Alert(title: Text("断开并清除同步凭据？"),
                  message: Text("将清除同步地址、基线快照、冲突记录及钥匙串凭据。本机书籍、进度、书签与批注全部保留。"),
                  primaryButton: .destructive(Text("断开并清除")) {
                      model.disconnectPortableSync()
                      syncConsent = false
                      showDavForm = false
                      davPassword = ""
                  },
                  secondaryButton: .cancel(Text("取消")))
        }
    }

    private var readingSyncStatusSection: some View {
        SheetSection("跨设备阅读记录同步（Windows 2.0 兼容）") {
            Text("默认完全离线。仅在你明确勾选同意并手动操作后，才同步阅读位置、书签、书籍元数据、高亮/笔记与删除墓碑（schema v2）。绝不上传书籍原文件、本地路径、文件名或密码；受限复制批注自动单向脱敏。")
                .font(.caption).foregroundColor(.secondary)
            Toggle(isOn: $syncConsent) {
                Text("我已了解并同意启用跨设备阅读记录同步")
                    .font(.footnote)
            }
            .accessibilityLabel(Text("同意启用跨设备阅读记录同步"))
            VStack(alignment: .leading, spacing: 4) {
                Text(syncHeadline)
                    .font(.subheadline.weight(.semibold))
                    .foregroundColor(model.portableSyncRunning ? EXRDesign.accent : .primary)
                if !st.deviceId.isEmpty {
                    Text("设备 ID：\(String(st.deviceId.prefix(8))) · 序号 \(st.seq)")
                        .font(.caption2).foregroundColor(.secondary)
                }
                if !st.username.isEmpty && st.backendKind == .webdav {
                    Text("账号：\(st.username)（\(st.hasStoredCredential ? "凭据已存钥匙串" : "仅内存或未保存")）")
                        .font(.caption2).foregroundColor(.secondary)
                }
                if st.lastSyncAt > 0 {
                    Text("上次同步：\(formatSyncDate(st.lastSyncAt))")
                        .font(.caption2).foregroundColor(.secondary)
                }
                if !st.lastSummary.isEmpty {
                    Text(st.lastSummary).font(.caption).foregroundColor(.secondary)
                }
                if st.redactedCount > 0 {
                    Text("已脱敏受限摘录：\(st.redactedCount) 条")
                        .font(.caption2).foregroundColor(.orange)
                }
                if !model.settings.saveHistory {
                    Text("已关闭“保存阅读进度与阅读统计”：本次不会同步阅读位置与书签，仅同步元数据与批注。")
                        .font(.caption2).foregroundColor(.orange)
                }
                if !model.portableSyncError.isEmpty {
                    Text(model.portableSyncError).font(.caption).foregroundColor(.red)
                } else if !model.portableSyncMessage.isEmpty {
                    Text(model.portableSyncMessage).font(.caption).foregroundColor(EXRDesign.accent)
                }
            }
            HStack(spacing: 8) {
                if model.portableSyncRunning {
                    Button("取消同步") { model.cancelPortableSync() }
                        .buttonStyle(.bordered)
                        .frame(minHeight: 44)
                        .accessibilityLabel(Text("取消当前同步"))
                } else {
                    Button("立即同步") { triggerPrimarySync() }
                        .buttonStyle(.borderedProminent)
                        .tint(EXRDesign.accent)
                        .frame(minHeight: 44)
                        .disabled(!syncConsent || model.busy)
                        .accessibilityLabel(Text("立即同步阅读记录"))
                }
                Button(st.backendKind == .webdav ? "更改 WebDAV" : "配置 WebDAV") {
                    davFormError = ""
                    if !st.webdavUrl.isEmpty { davUrl = st.webdavUrl }
                    if !st.username.isEmpty { davUsername = st.username }
                    showDavForm.toggle()
                }
                .buttonStyle(.bordered)
                .frame(minHeight: 44)
                .disabled(!syncConsent || model.portableSyncRunning)
                .accessibilityLabel(Text("配置 HTTPS WebDAV"))
            }
            HStack(spacing: 8) {
                Button("选择同步文件夹") {
                    dismissAndRun { model.selectingSyncFolder = true }
                }
                .buttonStyle(.bordered)
                .frame(minHeight: 44)
                .disabled(!syncConsent || model.portableSyncRunning || model.busy)
                .accessibilityLabel(Text("选择本地或共享同步文件夹"))
                if st.enabled || st.backendKind != .none || st.hasStoredCredential || st.baselineBookCount > 0 {
                    Button("断开并清除凭据") {
                        confirmDisconnect = true
                    }
                    .buttonStyle(.bordered)
                    .frame(minHeight: 44)
                    .disabled(model.portableSyncRunning)
                    .accessibilityLabel(Text("断开同步并清除凭据"))
                }
            }
        }
    }

    private var readingSyncDavForm: some View {
        SheetSection("HTTPS WebDAV 配置（拒绝重定向）") {
            TextField("https://dav.example.com/sync/", text: $davUrl)
                .textFieldStyle(.roundedBorder)
                .disableAutocorrection(true)
                .accessibilityLabel(Text("HTTPS WebDAV 目录地址"))
            TextField("用户名", text: $davUsername)
                .textFieldStyle(.roundedBorder)
                .disableAutocorrection(true)
                .accessibilityLabel(Text("WebDAV 用户名"))
            SecureField("密码或应用专用密码", text: $davPassword)
                .textFieldStyle(.roundedBorder)
                .accessibilityLabel(Text("WebDAV 密码"))
            Toggle("将凭据保存到系统钥匙串（绑定地址与用户名）", isOn: $davRemember)
                .font(.caption)
            Text("强制 HTTPS，校验证书，拒绝 30x 重定向；密码不会写入 sync.json 或日志。钥匙串不可用时将自动回退为仅本次运行内存使用。")
                .font(.caption2).foregroundColor(.secondary)
            if !davFormError.isEmpty {
                Text(davFormError).font(.caption).foregroundColor(.red)
            }
            HStack(spacing: 8) {
                Button("取消") {
                    davPassword = ""
                    showDavForm = false
                }
                .buttonStyle(.bordered)
                .frame(minHeight: 44)
                Spacer()
                Button("保存配置") {
                    davFormError = ""
                    model.configurePortableWebDAV(
                        url: davUrl,
                        username: davUsername,
                        password: davPassword,
                        rememberKeychain: davRemember) { result in
                        switch result {
                        case .success:
                            davPassword = ""
                            showDavForm = false
                        case .failure(let error):
                            davFormError = describeError(error)
                        }
                    }
                }
                .buttonStyle(.borderedProminent)
                .tint(EXRDesign.accent)
                .frame(minHeight: 44)
                .disabled(!syncConsent || davUrl.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || model.portableSyncRunning)
            }
        }
    }

    private var offlineSnapshotSection: some View {
        SheetSection("离线快照互通（无需服务器）") {
            Text("通过系统文件选择器导出或导入 Windows 2.0 兼容的设备快照 JSON（最大 8 MiB），在沙盒作用域内读写，不会接触其他目录。")
                .font(.caption).foregroundColor(.secondary)
            HStack(spacing: 10) {
                Button("导出快照") {
                    dismissAndRun { model.exportPortableSyncSnapshot() }
                }
                .buttonStyle(.bordered)
                .frame(minHeight: 44)
                .disabled(model.portableSyncRunning || model.busy)
                .accessibilityLabel(Text("导出 Windows 兼容设备快照"))
                Button("导入快照") {
                    dismissAndRun { model.importingSyncSnapshot = true }
                }
                .buttonStyle(.bordered)
                .frame(minHeight: 44)
                .disabled(model.portableSyncRunning || model.busy)
                .accessibilityLabel(Text("导入 Windows 兼容设备快照"))
            }
        }
    }

    private var conflictsSection: some View {
        SheetSection("同步冲突记录（\(st.conflicts.count) 条 · 已保留未丢弃）") {
            ForEach(Array(st.conflicts.prefix(8))) { conflict in
                VStack(alignment: .leading, spacing: 3) {
                    Text("另一设备（\(String(conflict.loserDeviceId.prefix(8)))）· \(conflict.loserColor)")
                        .font(.caption.weight(.semibold)).foregroundColor(.orange)
                    Text(conflict.loserText.isEmpty ? "（无文本）" : conflict.loserText)
                        .font(.caption).lineLimit(3)
                }
                .padding(8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: 8).fill(Color.orange.opacity(0.10)))
            }
            if st.conflicts.count > 8 {
                Text("以及另外 \(st.conflicts.count - 8) 条冲突记录。")
                    .font(.caption2).foregroundColor(.secondary)
            }
        }
    }

    private var legacyCloudSection: some View {
        DisclosureGroup("旧版云盘书库与原件共享（独立可选）", isExpanded: $showLegacySection) {
            VStack(alignment: .leading, spacing: 10) {
                    Text("此选项与上方跨设备阅读记录同步相互独立，仅用于通过产品同步模块共享旧版 9 类格式书库书目与原件副本（默认关闭，不自动联网）；PPT/PPTX 演示文稿仅保存在本机，不进入旧版目录或云盘原件共享。")
                    .font(.caption2).foregroundColor(.secondary)
                if model.syncConfigured {
                    Text(model.syncStatus).font(.caption.weight(.semibold))
                    if !model.syncMessage.isEmpty {
                        Text(model.syncMessage).font(.caption2).foregroundColor(.secondary)
                    }
                    HStack(spacing: 8) {
                        if model.syncRunning || model.syncPreparing {
                            Button("取消云盘同步") { model.cancelSync() }.buttonStyle(.bordered)
                        } else {
                            Button("同步书库原件") { model.syncNow() }
                                .buttonStyle(.borderedProminent).tint(EXRDesign.accent)
                                .disabled(model.busy)
                        }
                        Button("刷新云端书目") { model.refreshCloudBooks() }.buttonStyle(.bordered)
                        Button("更改连接") {
                            legacyFailure = ""
                            legacyRoot = model.accounts.current?.root ?? legacyRoot
                            showLegacyForm = true
                        }.buttonStyle(.bordered)
                    }
                }
                if !model.syncConfigured || showLegacyForm {
                    TextField("https://dav.example.com/books/", text: $legacyRoot)
                        .textFieldStyle(.roundedBorder)
                    TextField("用户名（可选）", text: $legacyUsername)
                        .textFieldStyle(.roundedBorder)
                    SecureField("密码或应用专用密码", text: $legacyPassword)
                        .textFieldStyle(.roundedBorder)
                    Toggle("将原件共享授权保存到系统钥匙串", isOn: $legacyRemember).font(.caption)
                    Toggle(isOn: $legacyConsent) {
                        Text("我同意将书库书目资料与原件副本上传到上述云盘").font(.caption)
                    }
                    Button("连接旧版云盘") {
                        legacyFailure = ""
                        model.connectSync(root: legacyRoot, username: legacyUsername,
                                          password: legacyPassword, remember: legacyRemember) { result in
                            switch result {
                            case .success:
                                legacyPassword = ""
                                showLegacyForm = false
                            case .failure(let error):
                                legacyFailure = describeError(error)
                            }
                        }
                    }
                    .buttonStyle(.bordered)
                    .disabled(!legacyConsent || legacyRoot.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ||
                              model.busy || model.syncRunning || model.syncPreparing)
                    if !legacyFailure.isEmpty {
                        Text(legacyFailure).font(.caption).foregroundColor(.red)
                    }
                }
            }
            .padding(.top, 8)
        }
        .padding(14)
        .background(RoundedRectangle(cornerRadius: 14).fill(Color.primary.opacity(0.04)))
    }

    private var syncHeadline: String {
        if model.portableSyncRunning {
            return "正在同步…（可随时取消）"
        }
        if !st.enabled || st.backendKind == .none {
            return "当前为离线状态（未启用跨设备同步）"
        }
        if st.backendKind == .webdav {
            return "已配置 HTTPS WebDAV：\(st.webdavUrl)"
        }
        return "已配置本地文件夹同步"
    }

    private func triggerPrimarySync() {
        guard syncConsent else { return }
        switch st.backendKind {
        case .webdav:
            model.runPortableWebDAVSync()
        case .folder:
            if st.folderPath.isEmpty {
                dismissAndRun { model.selectingSyncFolder = true }
            } else {
                model.runPortableFolderSync(folderURL: nil, folderPath: st.folderPath)
            }
        case .none:
            showDavForm = true
        }
    }

    private func formatSyncDate(_ epochMs: Int64) -> String {
        let formatter = DateFormatter()
        formatter.dateFormat = "yyyy-MM-dd HH:mm"
        return formatter.string(from: Date(timeIntervalSince1970: Double(epochMs) / 1000.0))
    }

    private func dismissAndRun(_ action: @escaping () -> Void) {
        presentation.wrappedValue.dismiss()
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) { action() }
    }
}

// MARK: - About

struct AboutSheet: View {
    @Environment(\.presentationMode) private var presentation

    private var formats: [CoreFormat] {
        guard let data = EXR2CoreBridge.formatsJson().data(using: .utf8),
              let list = try? JSONDecoder().decode([CoreFormat].self, from: data) else { return [] }
        return list
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text("关于 EXReader 2.0").font(.title3.bold())
                Spacer()
                Button("关闭") { presentation.wrappedValue.dismiss() }
            }
            .padding(.horizontal, 18).padding(.top, 16).padding(.bottom, 8)
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    SheetSection("版本") {
                        Text("EXReader 2.0 桌面与移动阅读器").font(.headline)
                        Text("产品核心 \(EXR2CoreBridge.clientVersion()) · 阅读引擎 SDK \(HOST_SDK_VERSION) · ABI \(HOST_ABI_VERSION)")
                            .font(.caption).foregroundColor(.secondary)
                        Text("原生 SwiftUI 界面、C++20 共享产品核心与 EXReader 公共 C SDK。")
                            .font(.callout).foregroundColor(.secondary)
                    }
                    SheetSection("支持格式与限制") {
                        Text(formats.map { "\($0.label.isEmpty ? formatDisplayName($0.id) : $0.label)（\($0.extensions.joined(separator: " / "))）" }
                            .joined(separator: "、"))
                            .font(.caption)
                        Text("PDF/CBZ 单文件上限 128 MiB，其他格式 32 MiB；PDF/CBZ/PPT/PPTX 固定版式（PPT/PPTX 通过 SDK 3.42 固定版式渲染，支持翻页、缩放、书签、精确页码恢复与原件导出，不支持文字搜索、目录或选字），EPUB/TXT/HTML/FB2/DOCX/RTF/MOBI 支持流式重排；支持 .htm/.xhtml、.fbz、.prc/.azw/.azw3/.kf8 别名。不接受原始 ZIP 或受保护/DRM 文档，不绕过任何保护。")
                            .font(.caption).foregroundColor(.secondary)
                    }
                    SheetSection("字体与许可") {
                        Text("应用内置 Noto Sans CJK SC（SIL Open Font License 1.1）用于中文排版，并遵守图书内嵌字体与样式。")
                            .font(.caption).foregroundColor(.secondary)
                        Text("EXReader SDK、产品模块及第三方组件许可见应用资源目录 licenses/、EXReader-LICENSE.txt 与 THIRD_PARTY_NOTICES.md。")
                            .font(.caption).foregroundColor(.secondary)
                    }
                    SheetSection("隐私") {
                        Text("书架、进度、批注、统计和搜索均在设备本地完成。默认不登录、不联网；只有在你明确同意并手动触发时才会通过 HTTPS WebDAV 或用户选择的快照/文件夹执行同步。")
                            .font(.caption).foregroundColor(.secondary)
                        Text("跨设备阅读记录同步兼容 Windows 2.0（schema v2），不包含书籍原文件、本地路径、文件名或密码；受限复制摘录支持单向粘性脱敏。")
                            .font(.caption).foregroundColor(.secondary)
                        Text("统计不包含正文、批注、搜索词或本机路径；标注导出和统计导出由共享 C++20 核心生成。")
                            .font(.caption).foregroundColor(.secondary)
                    }
                    SheetSection("已知限制") {
                        Text("· iOS 设备构建产物未签名，需要你使用自己的 Apple Developer 身份签名后才能安装到真机；macOS 为本机测试用 ad-hoc 开发者构建（未公证）；模拟器构建仅用于模拟器。\n· 跨设备阅读同步为手动触发（支持 HTTPS WebDAV 无重定向、离线 JSON 快照与用户选择的本地文件夹）；无后台定时同步；旧版云盘原件共享为独立可选项，且不包含 PPT/PPTX。\n· 扫描版 PDF OCR、CBZ/PPT/PPTX 文字搜索与竖排书写不在本版本范围内；PPT/PPTX 不提供虚假选字。\n· 朗读使用系统 AVSpeechSynthesizer 语音，实际音色取决于设备安装的系统语音。")
                            .font(.caption).foregroundColor(.secondary)
                    }
                }
                .padding(.horizontal, 18).padding(.bottom, 16)
            }
        }
        .frame(minWidth: 320, idealWidth: 520, minHeight: 320, idealHeight: 640)
    }
}
