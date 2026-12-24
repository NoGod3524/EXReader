// SPDX-License-Identifier: MIT
// Objective-C++ bridge header for the portable EXReader 2.0 C++20 product core.
// Only Foundation/CoreGraphics types cross this boundary; no C++ header is
// imported by Swift. Product state is owned by apps/reader/clients2.
#import <Foundation/Foundation.h>
#import <CoreGraphics/CoreGraphics.h>

NS_ASSUME_NONNULL_BEGIN

FOUNDATION_EXPORT NSErrorDomain const EXR2BridgeErrorDomain;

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
- (BOOL)updateBookMetaKey:(NSString *)key
                    title:(NSString *)title
                   author:(NSString *)author
                    error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(updateBookMeta(key:title:author:));
- (BOOL)updateProgressForBookKey:(NSString *)key
                            page:(NSInteger)page
                      totalPages:(NSInteger)totalPages
                progressPermille:(NSInteger)progressPermille
                        finished:(BOOL)finished
                           nowMs:(long long)nowMs
                           error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(updateProgress(bookKey:page:totalPages:progressPermille:finished:nowMs:));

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
- (BOOL)updateAnnotationId:(NSString *)annotationId
                     color:(NSInteger)color
                      note:(NSString *)note
                     nowMs:(long long)nowMs
                     error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(updateAnnotation(id:color:note:nowMs:));
- (BOOL)removeAnnotationId:(NSString *)annotationId
                     error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(removeAnnotation(id:));
- (NSString *)annotationsJsonForBookKey:(NSString *)bookKey
    NS_SWIFT_NAME(annotationsJson(bookKey:));
- (nullable NSString *)exportAnnotationsForBookKey:(NSString *)bookKey
                                             title:(NSString *)title
                                            format:(NSString *)format
                                             error:(NSError * _Nullable * _Nullable)error
    NS_SWIFT_NAME(exportAnnotations(bookKey:title:format:));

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
