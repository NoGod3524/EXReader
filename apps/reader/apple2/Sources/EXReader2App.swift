// SPDX-License-Identifier: MIT
import Foundation
import SwiftUI
import UniformTypeIdentifiers

@main
struct EXReader2App: App {
    @StateObject private var model = AppModel()

    var body: some Scene {
        WindowGroup {
            ContentView(model: model)
        }
    }
}

struct ContentView: View {
    @ObservedObject var model: AppModel
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        ZStack {
            EXRBackground()
            Group {
                if !model.ready {
                    StartupView(model: model)
                } else if let key = model.openedBookKey, let book = model.book(for: key) {
                    ReaderView(model: model, reader: model.reader, book: book)
                        .id(key)
                } else {
                    LibraryView(model: model)
                }
            }
            if !model.transientMessage.isEmpty {
                VStack {
                    Spacer()
                    Text(model.transientMessage)
                        .font(.footnote.weight(.medium))
                        .foregroundColor(.white)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 16)
                        .padding(.vertical, 10)
                        .background(Capsule().fill(Color.black.opacity(0.78)))
                        .padding(.horizontal, 24)
                        .padding(.bottom, 18)
                        .onTapGesture { model.transientMessage = "" }
                }
            }
            Color.clear
                .frame(width: 0, height: 0)
                .fileImporter(isPresented: $model.importingSyncSnapshot,
                              allowedContentTypes: [.json],
                              allowsMultipleSelection: false) { result in
                    model.handleImportSyncSnapshotSelection(result)
                }
            Color.clear
                .frame(width: 0, height: 0)
                .fileImporter(isPresented: $model.selectingSyncFolder,
                              allowedContentTypes: [.folder],
                              allowsMultipleSelection: false) { result in
                    model.handleSelectSyncFolder(result)
                }
        }
#if os(macOS)
        .frame(minWidth: 780, minHeight: 560)
#endif
        .onAppear {
            model.setSystemDark(colorScheme == .dark)
            model.start()
            AutomationRunner.shared.beginIfRequested(model: model)
        }
        .onChange(of: colorScheme) { value in
            model.setSystemDark(value == .dark)
        }
        .onChange(of: scenePhase) { value in
            if value == .background {
                model.handleAppBackground()
            } else if value != .active {
                model.persistNow()
            }
        }
        .onChange(of: model.transientMessage) { value in
            guard !value.isEmpty else { return }
            DispatchQueue.main.asyncAfter(deadline: .now() + 3.2) {
                if model.transientMessage == value { model.transientMessage = "" }
            }
        }
        .onOpenURL { url in
            model.handleOpenURL(url)
        }
        .fileImporter(isPresented: $model.importingFiles,
                      allowedContentTypes: model.importContentTypes,
                      allowsMultipleSelection: true) { result in
            model.handleImportSelection(result)
        }
        .fileExporter(isPresented: $model.exporting,
                      document: ExportDocument(data: model.exportData, file: model.exportFile),
                      contentType: model.exportUTType,
                      defaultFilename: model.exportFilename) { result in
            model.handleExportResult(result)
        }
    }
}

struct StartupView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        VStack(spacing: 16) {
            Image(systemName: "book.closed.fill")
                .font(.system(size: 52))
                .foregroundColor(EXRDesign.accent)
            Text("EXReader 2.0")
                .font(.system(size: 28, weight: .bold, design: .serif))
            if model.errorText.isEmpty && model.startupError.isEmpty {
                ProgressView()
                Text(model.statusText)
                    .font(.subheadline)
                    .foregroundColor(.secondary)
            } else {
                Text(model.statusText.isEmpty ? "初始化未完成" : model.statusText)
                    .font(.headline)
                Text(model.errorText.isEmpty ? model.startupError : model.errorText)
                    .font(.callout)
                    .foregroundColor(.secondary)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 28)
                Button("重试") {
                    model.retryStartup()
                }
                .buttonStyle(.borderedProminent)
                .tint(EXRDesign.accent)
            }
        }
        .padding(30)
        .frame(maxWidth: 460)
    }
}
