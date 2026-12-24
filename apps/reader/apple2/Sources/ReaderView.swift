// SPDX-License-Identifier: MIT
import Foundation
import SwiftUI
import CoreGraphics

struct ReaderView: View {
    @ObservedObject var model: AppModel
    @ObservedObject var reader: ReaderModel
    let book: CoreBook
    @StateObject private var speech = SpeechController()
    @Environment(\.colorScheme) private var colorScheme

    @State private var showSettings = false
    @State private var showSearch = false
    @State private var showNotes = false
    @State private var showNavigation = false
    @State private var showSelection = false
    @State private var zoom: CGFloat = 1.0
    @State private var lastZoom: CGFloat = 1.0

    private var annotations: [CoreAnnotation] {
        model.annotations(for: book.key)
    }

    var body: some View {
        VStack(spacing: 0) {
            header
            if !reader.errorText.isEmpty {
                HStack(spacing: 8) {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundColor(.orange)
                    Text(reader.errorText).font(.caption)
                    Spacer()
                    Button("关闭") { reader.errorText = "" }.font(.caption.weight(.semibold)).buttonStyle(.plain)
                }
                .padding(.horizontal, 14).padding(.vertical, 8)
                .background(Color.orange.opacity(0.14))
            }
            pageArea
            bottomBar
        }
        .background(exrColor(model.themePalette.background).ignoresSafeArea())
        .onAppear {
            model.setSystemDark(colorScheme == .dark)
        }
        .onChange(of: colorScheme) { value in
            model.setSystemDark(value == .dark)
        }
        .sheet(isPresented: $showSettings) {
            SettingsSheet(model: model)
        }
        .sheet(isPresented: $showSearch) {
            SearchSheet(model: model, reader: reader)
        }
        .sheet(isPresented: $showNavigation) {
            NavigationSheet(reader: reader)
        }
        .sheet(isPresented: $showNotes) {
            NotesSheet(model: model, reader: reader, bookKey: book.key)
        }
        .sheet(isPresented: $showSelection) {
            Group {
                if let frame = reader.frame {
                    SelectionSheet(reader: reader, context: frame.selection)
                }
            }
        }
        .onDisappear {
            speech.stop()
        }
        .environment(\.colorScheme, model.themePalette.resolvedDark ? .dark : .light)
    }

    private var header: some View {
        HStack(spacing: 8) {
            Button {
                speech.stop()
                model.closeCurrentBook()
            } label: {
                Image(systemName: "chevron.left")
                    .font(.system(size: 18, weight: .semibold))
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .foregroundColor(EXRDesign.accent)
            .accessibilityLabel(Text("返回书架"))
            VStack(alignment: .leading, spacing: 2) {
                Text(book.displayTitle)
                    .font(.headline)
                    .lineLimit(1)
                Text(reader.frame?.location ?? (reader.busy ? reader.statusText : "正在打开…"))
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 6)
            Button {
                if speech.speaking {
                    speech.stop()
                } else {
                    speech.speak(reader.frame?.pageText ?? "")
                    if !speech.speaking && !speech.status.isEmpty {
                        model.transientMessage = speech.status
                    }
                }
            } label: {
                Image(systemName: speech.speaking ? "speaker.wave.2.fill" : "speaker.wave.2")
                    .font(.system(size: 17, weight: .semibold))
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .foregroundColor(EXRDesign.accent)
            .disabled(reader.frame == nil || reader.busy || reader.frame?.book.isSlideDeck == true)
            .accessibilityLabel(Text(speech.speaking ? "停止朗读" : "朗读当前页"))
            Button {
                reader.addBookmark()
            } label: {
                Image(systemName: "bookmark")
                    .font(.system(size: 17, weight: .semibold))
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .foregroundColor(EXRDesign.accent)
            .disabled(reader.frame == nil || reader.busy)
            .accessibilityLabel(Text("添加书签"))
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(Color.primary.opacity(0.04))
    }

    private var pageArea: some View {
        GeometryReader { areaGeometry in
            ZStack {
                exrColor(model.themePalette.background)
                if reader.busy && reader.frame == nil {
                    VStack(spacing: 12) {
                        ProgressView()
                        Text(reader.statusText.isEmpty ? "正在打开…" : reader.statusText)
                            .font(.subheadline)
                            .foregroundColor(.secondary)
                    }
                } else if reader.frame == nil {
                    VStack(spacing: 12) {
                        Image(systemName: "book").font(.system(size: 40)).foregroundColor(.secondary)
                        Text(reader.errorText.isEmpty ? "无法显示书籍" : reader.errorText)
                            .font(.subheadline)
                            .multilineTextAlignment(.center)
                        Button("返回书架") { model.closeCurrentBook() }
                            .buttonStyle(.bordered)
                    }
                    .padding(24)
                } else if let frame = reader.frame {
                    GeometryReader { pageGeometry in
                        ScrollView([.horizontal, .vertical], showsIndicators: pageZoom(frame) > 1.02) {
                            Group {
                                if frame.images.count > 1 {
                                    HStack(spacing: 0) {
                                        ForEach(Array(frame.images.enumerated()), id: \.offset) { item in
                                            Image(decorative: item.element, scale: 1)
                                                .resizable()
                                                .scaledToFit()
                                                .frame(maxWidth: .infinity)
                                        }
                                    }
                                    .frame(width: pageGeometry.size.width * pageZoom(frame),
                                           height: pageGeometry.size.height * pageZoom(frame) * 0.96)
                                } else if let image = frame.images.first {
                                    Image(decorative: image, scale: 1)
                                        .resizable()
                                        .scaledToFit()
                                        .frame(width: pageGeometry.size.width * pageZoom(frame),
                                               height: pageGeometry.size.height * pageZoom(frame) * 0.96)
                                } else {
                                    Text("此页没有可显示的内容").foregroundColor(.secondary)
                                }
                            }
                            .frame(minWidth: pageGeometry.size.width, minHeight: pageGeometry.size.height)
                            .contentShape(Rectangle())
                            .accessibilityElement(children: .ignore)
                            .accessibilityLabel(Text(frame.pageText.isEmpty ? frame.location : "第 \(frame.pageIndex + 1) 页：\(frame.pageText)"))
                            .accessibilityValue(Text(frame.location))
                        }
                        .simultaneousGesture(
                            MagnificationGesture()
                                .onChanged { value in
                                    zoom = min(3.0, max(0.5, lastZoom * value))
                                }
                                .onEnded { _ in
                                    lastZoom = zoom
                                }
                        )
                        .onTapGesture(count: 2) {
                            withAnimation(.easeInOut(duration: 0.2)) {
                                zoom = zoom > 1.05 ? 1.0 : 1.8
                                lastZoom = zoom
                            }
                        }
                    }
                }
                if reader.busy && reader.frame != nil {
                    VStack {
                        Spacer()
                        HStack(spacing: 8) {
                            ProgressView().controlSize(.small)
                            Text(reader.statusText.isEmpty ? "处理中…" : reader.statusText)
                                .font(.caption)
                        }
                        .padding(.horizontal, 14).padding(.vertical, 8)
                        .background(RoundedRectangle(cornerRadius: 12).fill(Color.primary.opacity(0.08)))
                        .padding(.bottom, 12)
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .onAppear {
                model.setSystemDark(colorScheme == .dark)
                if reader.currentKey != book.key || reader.frame == nil {
                    reader.open(book: book, viewport: areaGeometry.size, settings: model.settings,
                                systemDark: colorScheme == .dark)
                }
            }
            .onChange(of: areaGeometry.size) { value in
                reader.updateViewport(value)
            }
        }
    }

    private var bottomBar: some View {
        VStack(spacing: 6) {
            if !reader.errorText.isEmpty || !reader.statusText.isEmpty {
                Text(!reader.errorText.isEmpty ? reader.errorText : reader.statusText)
                    .font(.caption2)
                    .foregroundColor(!reader.errorText.isEmpty ? .orange : .secondary)
                    .lineLimit(1)
            }
            if let frame = reader.frame, frame.book.isSlideDeck {
                Text("PPT/PPTX 固定版式：支持翻页、缩放、书签与原件导出；不支持文字搜索、目录或选字")
                    .font(.caption2)
                    .foregroundColor(.secondary)
                    .multilineTextAlignment(.center)
                    .lineLimit(2)
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ReaderToolButton(title: "上一页", symbol: "chevron.left") {
                        zoom = 1.0; lastZoom = 1.0
                        reader.turn(-1)
                    }
                    .disabled(reader.busy || reader.frame?.canPrev != true)
                    ReaderToolButton(title: "下一页", symbol: "chevron.right") {
                        zoom = 1.0; lastZoom = 1.0
                        reader.turn(1)
                    }
                    .disabled(reader.busy || reader.frame?.canNext != true)
                    Divider().frame(height: 30)
                    ReaderToolButton(title: "目录", symbol: "list.bullet.indent") {
                        reader.prepareNavigation()
                        showNavigation = true
                    }
                    .disabled(reader.frame == nil || reader.busy || reader.frame?.book.isSlideDeck == true)
                    ReaderToolButton(title: "查找", symbol: "magnifyingglass") {
                        reader.prepareSearch()
                        showSearch = true
                    }
                    .disabled(reader.frame == nil || reader.busy || reader.frame?.book.isSlideDeck == true)
                    ReaderToolButton(title: "选文", symbol: "text.cursor") {
                        showSelection = true
                    }
                    .disabled(reader.busy || reader.frame?.book.isSlideDeck == true ||
                              (reader.frame?.pageText.isEmpty ?? true))
                    ReaderToolButton(title: "书签", symbol: "bookmark.fill") {
                        reader.addBookmark()
                    }
                    .disabled(reader.frame == nil || reader.busy)
                    ReaderToolButton(title: "标注 \(annotations.count)", symbol: "text.badge.star") {
                        showNotes = true
                    }
                    .disabled(reader.frame == nil)
                    ReaderToolButton(title: "排版", symbol: "textformat.size") {
                        showSettings = true
                    }
                    Divider().frame(height: 30)
                    ReaderToolButton(title: "缩小", symbol: "minus.magnifyingglass") {
                        zoom = max(0.5, zoom - 0.25); lastZoom = zoom
                    }
                    ReaderToolButton(title: "放大", symbol: "plus.magnifyingglass") {
                        zoom = min(3.0, zoom + 0.25); lastZoom = zoom
                    }
                    if zoom != 1.0 {
                        ReaderToolButton(title: "重置", symbol: "arrow.counterclockwise") {
                            zoom = 1.0; lastZoom = 1.0
                        }
                    }
                    if speech.speaking {
                        ReaderToolButton(title: speech.paused ? "继续" : "暂停",
                                         symbol: speech.paused ? "play.fill" : "pause.fill") {
                            speech.togglePause()
                        }
                        ReaderToolButton(title: "停止", symbol: "stop.fill") {
                            speech.stop()
                        }
                    }
                }
                .padding(.horizontal, 4)
            }
            HStack(spacing: 10) {
                if let frame = reader.frame {
                    Text(frame.location).font(.caption).foregroundColor(.secondary).lineLimit(1)
                    Spacer()
                    Text(frame.progress).font(.caption).foregroundColor(.secondary).lineLimit(1)
                } else {
                    Text("EXReader 2.0").font(.caption).foregroundColor(.secondary)
                    Spacer()
                }
            }
            .padding(.horizontal, 8)
        }
        .padding(.vertical, 8)
        .background(Color.primary.opacity(0.05))
    }

    private func pageZoom(_ frame: ReaderFrame) -> CGFloat {
        let configured = frame.book.isFixed
            ? CGFloat(max(50, min(300, model.settings.fixedZoomPercent))) / 100.0
            : 1.0
        return zoom * configured
    }
}

struct ReaderToolButton: View {
    let title: String
    let symbol: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            VStack(spacing: 3) {
                Image(systemName: symbol).font(.system(size: 16, weight: .semibold))
                Text(title).font(.caption2).lineLimit(1)
            }
            .frame(minWidth: 50, minHeight: 44)
            .padding(.horizontal, 4)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .foregroundColor(EXRDesign.accent)
        .background(RoundedRectangle(cornerRadius: 10).fill(EXRDesign.accentSoft))
        .accessibilityLabel(Text(title))
    }
}
