// SPDX-License-Identifier: MIT
import Foundation
import SwiftUI
import UniformTypeIdentifiers

struct EXRBackground: View {
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        LinearGradient(
            colors: scheme == .dark
                ? [Color(red: 0.07, green: 0.09, blue: 0.09), Color(red: 0.10, green: 0.12, blue: 0.11)]
                : [Color(red: 0.96, green: 0.95, blue: 0.92), Color(red: 0.91, green: 0.94, blue: 0.91)],
            startPoint: .topLeading, endPoint: .bottomTrailing
        ).ignoresSafeArea()
    }
}

struct HeaderIconButton: View {
    let symbol: String
    let label: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: 17, weight: .semibold))
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .foregroundColor(EXRDesign.accent)
        .background(RoundedRectangle(cornerRadius: 12).fill(EXRDesign.accentSoft))
        .accessibilityLabel(Text(label))
    }
}

struct FilterChip: View {
    let title: String
    let selected: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Text(title)
                .font(.subheadline.weight(selected ? .semibold : .regular))
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .frame(minHeight: 36)
                .foregroundColor(selected ? .white : .primary)
                .background(Capsule().fill(selected ? EXRDesign.accent : Color.primary.opacity(0.07)))
        }
        .buttonStyle(.plain)
    }
}

struct LibraryView: View {
    @ObservedObject var model: AppModel
    @State private var dropTargeted = false
    @State private var editingBook: CoreBook?
    @State private var deletingBook: CoreBook?
    @State private var showSettings = false
    @State private var showStats = false
    @State private var showSync = false
    @State private var showAbout = false

    private let columns = [GridItem(.adaptive(minimum: 142, maximum: 196), spacing: 16)]

    private let sortTitles = ["最近阅读", "最近添加", "书名", "阅读进度"]

    var body: some View {
        VStack(spacing: 0) {
            header
            searchAndFilter
            if !model.errorText.isEmpty {
                errorBanner
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 22) {
                    if model.shelfBooks.isEmpty && model.cloudBooks.isEmpty {
                        emptyState
                    } else {
                        if !model.shelfBooks.isEmpty {
                            LazyVGrid(columns: columns, spacing: 20) {
                                ForEach(model.shelfBooks) { book in
                                    BookCardView(model: model, book: book,
                                                 onEdit: { editingBook = book },
                                                 onDelete: { deletingBook = book })
                                }
                            }
                        } else {
                            noResultsState
                        }
                        if !model.cloudBooks.isEmpty {
                            cloudSection
                        }
                    }
                }
                .padding(.horizontal, 20)
                .padding(.vertical, 16)
            }
        }
        .overlay(dropOverlay)
        .onDrop(of: [UTType.fileURL.identifier], isTargeted: $dropTargeted) { providers in
            handleDrop(providers)
        }
        .sheet(item: $editingBook) { book in
            EditBookSheet(model: model, book: book)
        }
        .sheet(isPresented: $showSettings) {
            SettingsSheet(model: model)
        }
        .sheet(isPresented: $showStats) {
            StatsSheet(model: model)
        }
        .sheet(isPresented: $showSync) {
            SyncSheet(model: model)
        }
        .sheet(isPresented: $showAbout) {
            AboutSheet()
        }
        .alert(item: $deletingBook) { book in
            Alert(title: Text("移除《\(book.displayTitle)》？"),
                  message: Text("将从本机书库删除这本书的导入原件、阅读进度和批注，操作无法撤销。"),
                  primaryButton: .destructive(Text("移除")) {
                      model.deleteBook(book)
                  },
                  secondaryButton: .cancel(Text("取消")))
        }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("EXReader 2.0")
                        .font(.system(size: 28, weight: .bold, design: .serif))
                        .foregroundColor(.primary)
                        .lineLimit(1)
                        .minimumScaleFactor(0.75)
                    Text(subtitle)
                        .font(.subheadline)
                        .foregroundColor(.secondary)
                        .lineLimit(1)
                }
                Spacer(minLength: 8)
                Button {
                    model.importingFiles = true
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "plus")
                        Text("导入").font(.subheadline.weight(.semibold))
                    }
                    .padding(.horizontal, 12)
                    .frame(height: 44)
                }
                .buttonStyle(.borderedProminent)
                .tint(EXRDesign.accent)
                .disabled(model.busy || !model.ready)
                .accessibilityLabel(Text("导入书籍"))
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    HeaderIconButton(symbol: "chart.bar.xaxis", label: "阅读统计") {
                        model.loadStatsReport()
                        showStats = true
                    }
                    HeaderIconButton(symbol: "arrow.triangle.2.circlepath", label: "云盘同步") {
                        showSync = true
                    }
                    HeaderIconButton(symbol: "gearshape", label: "阅读设置") {
                        showSettings = true
                    }
                    HeaderIconButton(symbol: "info.circle", label: "关于") {
                        showAbout = true
                    }
                }
            }
        }
        .padding(.horizontal, 20)
        .padding(.top, 18)
        .padding(.bottom, 12)
    }

    private var subtitle: String {
        if model.busy && !model.ready {
            return "正在准备本地书库…"
        }
        if model.busy {
            return model.statusText
        }
        return "本地优先 · 原生排版 · \(model.books.count) 本藏书"
    }

    private var searchAndFilter: some View {
        VStack(spacing: 10) {
            HStack(spacing: 10) {
                HStack(spacing: 8) {
                    Image(systemName: "magnifyingglass").foregroundColor(.secondary)
                    TextField("搜索书名、作者或格式", text: $model.shelfQuery)
                        .textFieldStyle(.plain)
                        .disableAutocorrection(true)
                    if !model.shelfQuery.isEmpty {
                        Button {
                            model.shelfQuery = ""
                        } label: {
                            Image(systemName: "xmark.circle.fill").foregroundColor(.secondary)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(Text("清除搜索"))
                    }
                }
                .padding(.horizontal, 12)
                .frame(height: 42)
                .background(RoundedRectangle(cornerRadius: 12).fill(Color.primary.opacity(0.06)))
                Menu {
                    ForEach(0..<sortTitles.count, id: \.self) { index in
                        Button {
                            model.shelfSort = index
                        } label: {
                            if model.shelfSort == index {
                                Label(sortTitles[index], systemImage: "checkmark")
                            } else {
                                Text(sortTitles[index])
                            }
                        }
                    }
                    Divider()
                    Button(model.shelfAscending ? "改为降序" : "改为升序") {
                        model.shelfAscending.toggle()
                    }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: model.shelfAscending ? "arrow.up" : "arrow.down")
                        Text(sortTitles[max(0, min(sortTitles.count - 1, model.shelfSort))])
                    }
                    .font(.subheadline)
                    .padding(.horizontal, 10)
                    .frame(height: 42)
                    .background(RoundedRectangle(cornerRadius: 12).fill(Color.primary.opacity(0.06)))
                }
                .accessibilityLabel(Text("排序方式"))
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    FilterChip(title: "全部", selected: model.shelfFilter == 0) { model.shelfFilter = 0 }
                    FilterChip(title: "在读", selected: model.shelfFilter == 1) { model.shelfFilter = 1 }
                    FilterChip(title: "收藏", selected: model.shelfFilter == 2) { model.shelfFilter = 2 }
                    FilterChip(title: "已读完", selected: model.shelfFilter == 3) { model.shelfFilter = 3 }
                    Spacer(minLength: 0)
                }
            }
        }
        .padding(.horizontal, 20)
        .padding(.bottom, 10)
    }

    private var errorBanner: some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: "exclamationmark.triangle.fill").foregroundColor(.orange)
            Text(model.errorText).font(.footnote).foregroundColor(.primary)
            Spacer()
            Button("关闭") { model.errorText = "" }
                .font(.footnote.weight(.semibold))
                .buttonStyle(.plain)
        }
        .padding(12)
        .background(RoundedRectangle(cornerRadius: 12).fill(Color.orange.opacity(0.16)))
        .padding(.horizontal, 20)
        .padding(.bottom, 6)
    }

    private var emptyState: some View {
        VStack(spacing: 14) {
            Spacer(minLength: 40)
            Image(systemName: "books.vertical.fill")
                .font(.system(size: 56))
                .foregroundColor(EXRDesign.accent)
            Text("书架还是空的")
                .font(.title2.bold())
            Text("导入 PDF、EPUB、CBZ、TXT、PPT、PPTX 等 11 种格式。\n书籍原件、阅读进度、批注和统计只保存在本机。")
                .font(.body)
                .foregroundColor(.secondary)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
            Button {
                model.importingFiles = true
            } label: {
                Label("导入第一本书", systemImage: "plus")
                    .padding(.horizontal, 12).frame(minHeight: 44)
            }
            .buttonStyle(.borderedProminent)
            .tint(EXRDesign.accent)
            Text("也可以把文件拖到窗口，或在“访达 / 文件”中用 EXReader 2.0 打开。")
                .font(.footnote)
                .foregroundColor(.secondary)
                .multilineTextAlignment(.center)
            Spacer(minLength: 40)
        }
        .frame(maxWidth: .infinity)
        .padding(28)
        .background(RoundedRectangle(cornerRadius: 20).fill(Color.primary.opacity(0.04)))
    }

    private var noResultsState: some View {
        VStack(spacing: 10) {
            Image(systemName: "magnifyingglass").font(.system(size: 34)).foregroundColor(.secondary)
            Text("没有符合条件的书籍").font(.headline)
            Text("试试更换筛选条件或清空搜索文字。").font(.subheadline).foregroundColor(.secondary)
            Button("清空搜索与筛选") {
                model.shelfQuery = ""
                model.shelfFilter = 0
            }
            .buttonStyle(.bordered)
        }
        .frame(maxWidth: .infinity)
        .padding(30)
        .background(RoundedRectangle(cornerRadius: 18).fill(Color.primary.opacity(0.04)))
    }

    private var cloudSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("云盘中的其他书籍")
                .font(.headline)
            Text("这些条目来自你手动同步的 WebDAV 云盘；点击下载后会校验 SHA-256 并导入本机书库。")
                .font(.caption)
                .foregroundColor(.secondary)
            ForEach(model.cloudBooks) { item in
                HStack(spacing: 12) {
                    Image(systemName: "icloud.and.arrow.down")
                        .font(.title3).foregroundColor(EXRDesign.accent)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(item.title.isEmpty ? "未命名书籍" : item.title).font(.subheadline.weight(.semibold))
                        Text("\(item.author.isEmpty ? "未知作者" : item.author) · \(formatDisplayName(item.format))")
                            .font(.caption).foregroundColor(.secondary)
                    }
                    Spacer()
                    Button("下载并导入") {
                        model.downloadCloudBook(item)
                    }
                    .buttonStyle(.bordered)
                    .disabled(model.busy)
                }
                .padding(12)
                .background(RoundedRectangle(cornerRadius: 12).fill(Color.primary.opacity(0.05)))
            }
        }
    }

    private var dropOverlay: some View {
        Group {
            if dropTargeted {
                ZStack {
                    Color.black.opacity(0.25).ignoresSafeArea()
                    VStack(spacing: 12) {
                        Image(systemName: "tray.and.arrow.down.fill").font(.system(size: 42))
                        Text("松开以导入书籍").font(.title3.bold())
                        Text("PDF · EPUB · CBZ · TXT · HTML · FB2 · DOCX · RTF · MOBI · PPT · PPTX")
                            .font(.caption)
                    }
                    .foregroundColor(.white)
                    .padding(28)
                    .background(RoundedRectangle(cornerRadius: 20).fill(EXRDesign.accent.opacity(0.92)))
                }
                .allowsHitTesting(false)
            }
        }
    }

    private func handleDrop(_ providers: [NSItemProvider]) -> Bool {
        let matching = providers.filter {
            $0.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier)
        }
        guard !matching.isEmpty else { return false }
        let group = DispatchGroup()
        let lock = NSLock()
        var urls: [URL] = []
        for provider in matching {
            group.enter()
            provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { item, _ in
                var url: URL?
                if let data = item as? Data {
                    url = URL(dataRepresentation: data, relativeTo: nil)
                    if url == nil, let text = String(data: data, encoding: .utf8) {
                        url = URL(string: text.trimmingCharacters(in: .whitespacesAndNewlines))
                    }
                } else if let value = item as? URL {
                    url = value
                } else if let value = item as? NSURL {
                    url = value as URL
                } else if let string = item as? String {
                    url = URL(string: string)
                }
                if let url {
                    lock.lock()
                    urls.append(url)
                    lock.unlock()
                }
                group.leave()
            }
        }
        group.notify(queue: .main) {
            if urls.isEmpty {
                self.model.transientMessage = "拖放的文件无法读取"
            } else {
                self.model.importFiles(urls)
            }
        }
        return true
    }
}

struct BookCardView: View {
    @ObservedObject var model: AppModel
    let book: CoreBook
    let onEdit: () -> Void
    let onDelete: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ZStack(alignment: .topTrailing) {
                BookCoverView(model: model, book: book)
                    .aspectRatio(2.0 / 3.0, contentMode: .fit)
                    .frame(maxWidth: .infinity)
                    .clipShape(RoundedRectangle(cornerRadius: 11))
                    .shadow(color: Color.black.opacity(0.16), radius: 7, x: 0, y: 4)
                    .contentShape(Rectangle())
                    .onTapGesture { model.openBook(book) }
                Button {
                    model.setFavorite(book, favorite: !book.favorite)
                } label: {
                    Image(systemName: book.favorite ? "heart.fill" : "heart")
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundColor(book.favorite ? Color(red: 1.0, green: 0.45, blue: 0.52) : .white)
                        .frame(width: 32, height: 32)
                        .background(Circle().fill(Color.black.opacity(0.36)))
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(Text(book.favorite ? "取消收藏" : "收藏"))
            }
            VStack(alignment: .leading, spacing: 8) {
                Text(book.displayTitle)
                    .font(.subheadline.weight(.semibold))
                    .foregroundColor(.primary)
                    .lineLimit(2)
                    .multilineTextAlignment(.leading)
                Text("\(book.authorText) · \(formatDisplayName(book.format))")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .lineLimit(1)
                VStack(alignment: .leading, spacing: 4) {
                    GeometryReader { geometry in
                        ZStack(alignment: .leading) {
                            Capsule().fill(Color.primary.opacity(0.12))
                            Capsule().fill(EXRDesign.accent)
                                .frame(width: max(4, geometry.size.width * CGFloat(book.progressFraction)))
                        }
                    }
                    .frame(height: 4)
                    HStack {
                        Text(progressCaption)
                            .font(.caption2)
                            .foregroundColor(.secondary)
                            .lineLimit(1)
                        Spacer()
                        Text(book.finished ? "已读完" : "\(book.progressPercent)%")
                            .font(.caption2.weight(.semibold))
                            .foregroundColor(EXRDesign.accent)
                    }
                }
            }
            .contentShape(Rectangle())
            .onTapGesture { model.openBook(book) }
        }
        .contextMenu {
            Button {
                model.openBook(book)
            } label: { Label("打开阅读", systemImage: "book") }
            Button {
                model.setFavorite(book, favorite: !book.favorite)
            } label: { Label(book.favorite ? "取消收藏" : "收藏", systemImage: book.favorite ? "heart.slash" : "heart") }
            Button {
                onEdit()
            } label: { Label("编辑书籍信息", systemImage: "pencil") }
            Button {
                model.exportOriginal(book)
            } label: { Label("导出原件", systemImage: "square.and.arrow.up") }
            Divider()
            Button(role: .destructive) {
                onDelete()
            } label: { Label("移除", systemImage: "trash") }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text("\(book.displayTitle)，\(progressCaption)"))
    }

    private var progressCaption: String {
        if book.lastOpenedAt > 0 || book.page > 0 || book.progressPermille > 0 {
            return "上次读至 \(book.page + 1) 页"
        }
        return "尚未开始"
    }
}

struct BookCoverView: View {
    @ObservedObject var model: AppModel
    let book: CoreBook

    var body: some View {
        Group {
            if let image = model.coverImage(for: book) {
                Image(decorative: image, scale: 1)
                    .resizable()
                    .scaledToFill()
            } else {
                generatedCover
            }
        }
        .clipped()
    }

    private var generatedCover: some View {
        let palette = coverPalette
        return ZStack {
            LinearGradient(colors: palette, startPoint: .topLeading, endPoint: .bottomTrailing)
            VStack(spacing: 8) {
                HStack {
                    Text(formatDisplayName(book.format))
                        .font(.caption2.bold())
                        .padding(.horizontal, 8).padding(.vertical, 4)
                        .background(Capsule().fill(Color.white.opacity(0.22)))
                    Spacer()
                }
                Spacer()
                Image(systemName: formatSymbol(book.format))
                    .font(.system(size: 28, weight: .medium))
                    .opacity(0.9)
                Text(book.displayTitle)
                    .font(.system(size: 16, weight: .bold, design: .serif))
                    .multilineTextAlignment(.center)
                    .lineLimit(4)
                    .minimumScaleFactor(0.75)
                Spacer()
                Rectangle().fill(Color.white.opacity(0.35)).frame(height: 1)
                Text(book.authorText)
                    .font(.caption2)
                    .lineLimit(1)
                    .opacity(0.9)
            }
            .padding(12)
            .foregroundColor(.white)
        }
    }

    private var coverPalette: [Color] {
        let palettes: [[Color]] = [
            [Color(red: 0.10, green: 0.34, blue: 0.31), Color(red: 0.18, green: 0.50, blue: 0.42)],
            [Color(red: 0.34, green: 0.22, blue: 0.14), Color(red: 0.60, green: 0.40, blue: 0.23)],
            [Color(red: 0.17, green: 0.25, blue: 0.44), Color(red: 0.32, green: 0.43, blue: 0.68)],
            [Color(red: 0.38, green: 0.20, blue: 0.28), Color(red: 0.62, green: 0.36, blue: 0.46)],
            [Color(red: 0.19, green: 0.31, blue: 0.19), Color(red: 0.39, green: 0.55, blue: 0.32)]
        ]
        let value = book.key.unicodeScalars.reduce(0) { ($0 &* 31 &+ Int($1.value)) & 0x7FFFFFFF }
        return palettes[value % palettes.count]
    }
}

struct EditBookSheet: View {
    @ObservedObject var model: AppModel
    let book: CoreBook
    @Environment(\.presentationMode) private var presentation
    @State private var title: String
    @State private var author: String
    @State private var series: String
    @State private var seriesIndexText: String
    @State private var tagsText: String
    @State private var failure = ""

    init(model: AppModel, book: CoreBook) {
        self.model = model
        self.book = book
        _title = State(initialValue: book.title)
        _author = State(initialValue: book.author)
        _series = State(initialValue: book.seriesText)
        _seriesIndexText = State(initialValue: book.seriesOrder > 0 ? String(book.seriesOrder) : "")
        _tagsText = State(initialValue: book.tagList.joined(separator: ", "))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("编辑书籍信息").font(.headline)
                Spacer()
                Button("关闭") { presentation.wrappedValue.dismiss() }
            }
            TextField("书名", text: $title)
                .textFieldStyle(.roundedBorder)
            TextField("作者", text: $author)
                .textFieldStyle(.roundedBorder)
            HStack(spacing: 10) {
                TextField("系列（可选）", text: $series)
                    .textFieldStyle(.roundedBorder)
                TextField("卷号", text: $seriesIndexText)
                    .textFieldStyle(.roundedBorder)
                    .frame(maxWidth: 96)
            }
            TextField("标签（用逗号分隔，可选）", text: $tagsText)
                .textFieldStyle(.roundedBorder)
            if !failure.isEmpty {
                Text(failure).font(.caption).foregroundColor(.red)
            }
            Text("标题、作者、系列与标签保存在 EXReader 2.0 书库元数据中，支持书架搜索与跨设备同步。")
                .font(.caption).foregroundColor(.secondary)
            HStack {
                Spacer()
                Button("取消") { presentation.wrappedValue.dismiss() }
                Button("保存") {
                    let parsedIndex = max(0, min(9999, Int(seriesIndexText.trimmingCharacters(in: .whitespaces)) ?? 0))
                    let separators = CharacterSet(charactersIn: ",，;；")
                    let parsedTags = tagsText
                        .components(separatedBy: separators)
                        .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                        .filter { !$0.isEmpty }
                    model.updateBookDetails(key: book.key, title: title, author: author,
                                            series: series, seriesIndex: parsedIndex,
                                            tags: parsedTags, metaEdited: true) { result in
                        switch result {
                        case .success:
                            presentation.wrappedValue.dismiss()
                        case .failure(let error):
                            failure = describeError(error)
                        }
                    }
                }
                .buttonStyle(.borderedProminent)
                .tint(EXRDesign.accent)
                .disabled(title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || model.busy)
            }
        }
        .padding(20)
        .frame(minWidth: 320, idealWidth: 440)
    }
}
