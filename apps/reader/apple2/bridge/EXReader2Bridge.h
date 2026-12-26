// SPDX-License-Identifier: MIT
// Objective-C++ bridge header for the portable EXReader 2.0 C++20 product core
// and cross-device reading-state sync engine (portable-sync2).
// Only Foundation/CoreGraphics types cross this boundary; no C++ header is
// imported by Swift. Product state is owned by apps/reader/clients2.
#import <Foundation/Foundation.h>
#import <CoreGraphics/CoreGraphics.h>

NS_ASSUME_NONNULL_BEGIN

FOUNDATION_EXPORT NSErrorDomain const EXR2BridgeErrorDomain;
FOUNDATION_EXPORT NSInteger const EXR2DavErrorNotFound;

// Narrow WebDAV callback protocol for Foundation URLSession transport.
// Implementations MUST enforce TLS certificate validation, refuse HTTP redirects,
// attach credentials only to the validated root URL, bound responses, and never log secrets.
@protocol EXR2DavTransport <NSObject>
- (nullable NSString *)propfindRootURL:(NSString *)rootURL
                                 error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(propfind(rootURL:));
- (nullable NSString *)getSnapshotRootURL:(NSString *)rootURL
                                 deviceID:(NSString *)deviceID
                                    error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(getSnapshot(rootURL:deviceID:));
- (BOOL)putSnapshotRootURL:(NSString *)rootURL
                  deviceID:(NSString *)deviceID
                      json:(NSString *)json
                     error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(putSnapshot(rootURL:deviceID:json:));
@end

// Opaque handle holding a DataStoreDraft captured on the main queue before sync I/O.
@interface EXR2SyncDraftHandle : NSObject
@end

// Opaque handle holding the merged SyncResult computed off the main queue.
@interface EXR2SyncRunResult : NSObject
@property (nonatomic, readonly) BOOL ok;
@property (nonatomic, readonly) BOOL cancelled;
@property (nonatomic, readonly, copy) NSString *reportJson;
@end

@interface EXR2Settings : NSObject
@property (nonatomic) NSInteger fontPoint;
@property (nonatomic) NSInteger linePercent;
@property (nonatomic) NSInteger paragraphPoint;
@property (nonatomic) NSInteger marginPoint;
@property (nonatomic) NSInteger theme;
@property (nonatomic) BOOL originalColors;
@property (nonatomic) NSInteger direction;
@property (nonatomic) NSInteger fixedZoomPercent;
@property (nonatomic) NSInteger comicLayout;
@property (nonatomic) BOOL comicRtl;
@property (nonatomic) BOOL comicCoverAlone;
@property (nonatomic) BOOL comicAutoCrop;
@property (nonatomic) BOOL comicShowOriginal;
@property (nonatomic) NSInteger comicSafetyPermille;
@property (nonatomic) NSInteger dailyGoalMinutes;
@property (nonatomic) BOOL saveHistory;
- (instancetype)init;
@end

@interface EXR2CoreBridge : NSObject
+ (NSString *)clientVersion NS_SWIFT_NAME(clientVersion());
+ (NSString *)sdkFormatsJson NS_SWIFT_NAME(formatsJson());
+ (NSString *)detectFormatForFileName:(NSString *)fileName
                                 mime:(NSString *)mime
                                 head:(nullable NSData *)head
    NS_SWIFT_NAME(detectFormat(fileName:mime:head:));
+ (NSArray<NSNumber *> *)themeColorsForPreset:(NSInteger)preset
                                   systemDark:(BOOL)systemDark
    NS_SWIFT_NAME(themeColors(preset:systemDark:));
+ (BOOL)comicWideWidth:(double)width
                height:(double)height
    NS_SWIFT_NAME(isWideComicPage(width:height:));

// Production WebDAV URL validation (HTTPS only, no userinfo/query/fragment/traversal).
+ (nullable NSString *)syncValidateUrl:(NSString *)rawUrl
                                 error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(syncValidateUrl(_:));
+ (NSString *)syncRedactUrl:(NSString *)rawUrl
    NS_SWIFT_NAME(syncRedactUrl(_:));

- (nullable instancetype)initWithDirectory:(NSString *)directory
                                     error:(NSError * _Nullable * _Nullable)error;
@property (nonatomic, readonly, copy) NSString *directory;

- (BOOL)saveWithError:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(save());
- (NSString *)snapshotJson NS_SWIFT_NAME(snapshotJson());
- (nullable NSString *)setSettings:(EXR2Settings *)settings
                             error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(setSettings(_:));

- (NSString *)shelfJsonFilter:(NSInteger)filter
                         sort:(NSInteger)sort
                    ascending:(BOOL)ascending
                        query:(NSString *)query
    NS_SWIFT_NAME(shelfJson(filter:sort:ascending:query:));

- (BOOL)upsertBookSha256:(NSString *)sha256
                   title:(NSString *)title
                  author:(NSString *)author
                  format:(NSString *)format
                   bytes:(long long)bytes
                   sdkId:(long long)sdkId
                   nowMs:(long long)nowMs
                   error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(upsertBook(sha256:title:author:format:bytes:sdkId:nowMs:));
- (BOOL)removeBookKey:(NSString *)key
                error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(removeBook(key:));
- (BOOL)setFavorite:(BOOL)favorite
         forBookKey:(NSString *)key
              error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(setFavorite(_:forBookKey:));
- (BOOL)setFavorite:(BOOL)favorite
         forBookKey:(NSString *)key
              nowMs:(long long)nowMs
              error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(setFavorite(_:forBookKey:nowMs:));
- (BOOL)updateBookMetaKey:(NSString *)key
                    title:(NSString *)title
                   author:(NSString *)author
                    error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(updateBookMeta(key:title:author:));
- (BOOL)updateBookDetailsKey:(NSString *)key
                       title:(NSString *)title
                      author:(NSString *)author
                      series:(NSString *)series
                 seriesIndex:(NSInteger)seriesIndex
                        tags:(NSArray<NSString *> *)tags
                  metaEdited:(BOOL)metaEdited
                       nowMs:(long long)nowMs
                       error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(updateBookDetails(key:title:author:series:seriesIndex:tags:metaEdited:nowMs:));
- (BOOL)updateProgressForBookKey:(NSString *)key
                            page:(NSInteger)page
                      totalPages:(NSInteger)totalPages
                progressPermille:(NSInteger)progressPermille
                        finished:(BOOL)finished
                           nowMs:(long long)nowMs
                           error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(updateProgress(bookKey:page:totalPages:progressPermille:finished:nowMs:));
- (BOOL)updateFlowProgressForBookKey:(NSString *)key
                                part:(NSInteger)part
                              offset:(long long)offset
                         displayPage:(NSInteger)displayPage
                    progressPermille:(NSInteger)progressPermille
                            finished:(BOOL)finished
                               nowMs:(long long)nowMs
                               error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(updateFlowProgress(bookKey:part:offset:displayPage:progressPermille:finished:nowMs:));
- (BOOL)updateFixedViewStateForBookKey:(NSString *)key
                              rotation:(NSInteger)rotation
                              fraction:(float)fraction
                                 ratio:(float)ratio
                                   pan:(float)pan
                              zoomMode:(NSInteger)zoomMode
                                 nowMs:(long long)nowMs
                                 error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(updateFixedViewState(bookKey:rotation:fraction:ratio:pan:zoomMode:nowMs:));

- (nullable NSString *)addAnnotationForBookKey:(NSString *)bookKey
                                          kind:(NSInteger)kind
                                         color:(NSInteger)color
                                          page:(NSInteger)page
                                         start:(long long)start
                                           end:(long long)end
                                         quote:(NSString *)quote
                                          note:(NSString *)note
                                     sdkNoteId:(long long)sdkNoteId
                                         nowMs:(long long)nowMs
                                         error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(addAnnotation(bookKey:kind:color:page:start:end:quote:note:sdkNoteId:nowMs:));
- (nullable NSString *)addAnnotationExtendedForBookKey:(NSString *)bookKey
                                                  kind:(NSInteger)kind
                                                 color:(NSInteger)color
                                                  page:(NSInteger)page
                                               endPage:(NSInteger)endPage
                                                 start:(long long)start
                                                   end:(long long)end
                                                isFlow:(BOOL)isFlow
                                                  part:(NSInteger)part
                                             byteStart:(long long)byteStart
                                               byteEnd:(long long)byteEnd
                                             charStart:(long long)charStart
                                               charEnd:(long long)charEnd
                                             pageLabel:(NSString *)pageLabel
                                               chapter:(NSString *)chapter
                                                prefix:(NSString *)prefix
                                                suffix:(NSString *)suffix
                                         quoteRedacted:(BOOL)quoteRedacted
                                                 quote:(NSString *)quote
                                                  note:(NSString *)note
                                             sdkNoteId:(long long)sdkNoteId
                                                 nowMs:(long long)nowMs
                                                 error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(addAnnotationExtended(bookKey:kind:color:page:endPage:start:end:isFlow:part:byteStart:byteEnd:charStart:charEnd:pageLabel:chapter:prefix:suffix:quoteRedacted:quote:note:sdkNoteId:nowMs:));
- (BOOL)updateAnnotationId:(NSString *)annotationId
                     color:(NSInteger)color
                      note:(NSString *)note
                     nowMs:(long long)nowMs
                     error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(updateAnnotation(id:color:note:nowMs:));
- (BOOL)removeAnnotationId:(NSString *)annotationId
                     error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(removeAnnotation(id:));
- (BOOL)setAnnotationRedactedId:(NSString *)annotationId
                       redacted:(BOOL)redacted
                          nowMs:(long long)nowMs
                          error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(setAnnotationRedacted(id:redacted:nowMs:));
- (BOOL)isAnnotationRedactedId:(NSString *)annotationId
    NS_SWIFT_NAME(isAnnotationRedacted(id:));
- (NSString *)annotationsJsonForBookKey:(NSString *)bookKey
    NS_SWIFT_NAME(annotationsJson(bookKey:));
- (nullable NSString *)exportAnnotationsForBookKey:(NSString *)bookKey
                                             title:(NSString *)title
                                            format:(NSString *)format
                                             error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(exportAnnotations(bookKey:title:format:));

// Portable Cross-Device Sync v2 (Windows Desktop 2.0 schema v2 compatible).
// Threading contract:
//   1) Call beginSyncDraft(nowMs:) on the main queue.
//   2) Call runFolderSync/runDavSync/prepareOfflineImport on a background queue.
//   3) Call applySyncResult(_:nowMs:) on the main queue (calls store.save()).
- (NSString *)syncStatusJson NS_SWIFT_NAME(syncStatusJson());
- (nullable NSString *)syncConfigureEnabled:(BOOL)enabled
                                    backend:(NSInteger)backend
                                 folderPath:(NSString *)folderPath
                                  webdavUrl:(NSString *)webdavUrl
                                   username:(NSString *)username
                        hasStoredCredential:(BOOL)hasStoredCredential
                                      error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(syncConfigure(enabled:backend:folderPath:webdavUrl:username:hasStoredCredential:));
- (void)syncCancel NS_SWIFT_NAME(syncCancel());
- (nullable NSString *)syncDisconnectWithError:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(syncDisconnect());
- (nullable EXR2SyncDraftHandle *)beginSyncDraftAtMs:(long long)nowMs
                                               error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(beginSyncDraft(nowMs:));
- (EXR2SyncRunResult *)runFolderSyncWithDraft:(EXR2SyncDraftHandle *)draft
                                   folderPath:(NSString *)folderPath
                                        nowMs:(long long)nowMs
    NS_SWIFT_NAME(runFolderSync(draft:folderPath:nowMs:));
- (EXR2SyncRunResult *)runDavSyncWithDraft:(EXR2SyncDraftHandle *)draft
                                 webdavUrl:(NSString *)webdavUrl
                                  username:(NSString *)username
                                 transport:(id<EXR2DavTransport>)transport
                                     nowMs:(long long)nowMs
    NS_SWIFT_NAME(runDavSync(draft:webdavUrl:username:transport:nowMs:));
- (nullable NSString *)exportSyncSnapshotAtMs:(long long)nowMs
                                        error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(exportSyncSnapshot(nowMs:));
- (EXR2SyncRunResult *)prepareOfflineImportWithDraft:(EXR2SyncDraftHandle *)draft
                                        snapshotJson:(NSString *)snapshotJson
                                               nowMs:(long long)nowMs
    NS_SWIFT_NAME(prepareOfflineImport(draft:snapshotJson:nowMs:));
- (nullable NSString *)applySyncResult:(EXR2SyncRunResult *)result
                                 nowMs:(long long)nowMs
                                 error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(applySyncResult(_:nowMs:));

- (BOOL)addStatsReadingForBookKey:(NSString *)bookKey
                            title:(NSString *)title
                           format:(NSString *)format
                       totalPages:(NSInteger)totalPages
                             page:(NSInteger)page
                          seconds:(long long)seconds
                        pageTurns:(NSInteger)pageTurns
                            nowMs:(long long)nowMs
                  tzOffsetMinutes:(NSInteger)tzOffsetMinutes
                            error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(addStatsReading(bookKey:title:format:totalPages:page:seconds:pageTurns:nowMs:tzOffsetMinutes:));
- (NSString *)statsReportJsonAtMs:(long long)nowMs
                  tzOffsetMinutes:(NSInteger)tzOffsetMinutes
    NS_SWIFT_NAME(statsReportJson(nowMs:tzOffsetMinutes:));
- (nullable NSString *)statsExportFormat:(NSString *)format
                                   nowMs:(long long)nowMs
                         tzOffsetMinutes:(NSInteger)tzOffsetMinutes
                                   error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(statsExport(format:nowMs:tzOffsetMinutes:));
- (BOOL)setStatsGoalMinutes:(NSInteger)minutes
                      error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(setStatsGoal(minutes:));
- (BOOL)clearStatsWithError:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(clearStats());

+ (NSArray<NSArray<NSNumber *> *> *)comicSpreadsForPageCount:(NSInteger)pageCount
                                                    coverAlone:(BOOL)coverAlone
                                                          wide:(NSArray<NSNumber *> *)wide
    NS_SWIFT_NAME(comicSpreads(pageCount:coverAlone:wide:));
+ (NSArray<NSNumber *> *)visualSpreadOrderPages:(NSArray<NSNumber *> *)pages
                                              rtl:(BOOL)rtl
    NS_SWIFT_NAME(visualSpreadOrder(pages:rtl:));
+ (CGRect)comicCropForRGBA:(NSData *)rgba
                       width:(NSInteger)width
                      height:(NSInteger)height
              safetyPermille:(NSInteger)safetyPermille
                    autoCrop:(BOOL)autoCrop
                showOriginal:(BOOL)showOriginal
    NS_SWIFT_NAME(comicCrop(rgba:width:height:safetyPermille:autoCrop:showOriginal:));
@end

NS_ASSUME_NONNULL_END

#if defined(EXR_APPLE2_LARGE)
#include "../../large-docs2/large_docs2.h"
static inline int64_t exr2AppleSourceLimit(void) { return EXR2_LARGE_MAX_BYTES; }
static inline int exr2AppleCanCopy(const exr2_large_document *owner) {
    return exr2_large_permits(owner, EXR_PDF_PERMIT_COPY);
}
static inline int exr2AppleCanAnnotate(const exr2_large_document *owner) {
    return exr2_large_permits(owner, EXR_PDF_PERMIT_ANNOTATE);
}
#endif
