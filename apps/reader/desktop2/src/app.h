// SPDX-License-Identifier: MIT
#pragma once
#include "drawing.h"
#include "opds_desktop.h"
#include "library.h"
#include "notes.h"
#include "stats.h"
#include "sync.h"
#include "speech.h"
#include "translate.h"
#include <shellapi.h>
#include <chrono>

namespace desk {
enum class Zoom : int { Free=0, Page=1, Width=2 };
enum class Tab : int { Pages, Outline, Marks, Notes, Search };
enum class HomeView : int { Overview, Library, Stats };
enum class Popup { None, More, Zoom, Keys, About, Properties, Password, External, Text, Clear, Forget,
                   Import, Sort, SeriesMenu, TagMenu, BookMenu, CoverEditor, EditBook, RemoveBook,
                   Typography, FontMenu,
                   EditNote, DeleteNote, ExportNotes,
                   ComicMenu,
                   Stats, ResetStats, ExportStats,
                   Sync, SyncDisconnect, Opds,
                   Speech, Enhance, Translate, TranslateConfirm,
                   View };
enum class Drag { None, Pan, Text, Rail, Horizontal, Sidebar, Recent, Artwork };
enum class Edit { Page, Search, Password, LibSearch, MetaTitle, MetaAuthor, MetaSeries, MetaIndex, MetaTags,
                  CustomBg, CustomInk, NoteSearch, NoteText,
                  SyncPath, SyncUrl, SyncUser, SyncPass,
                  TransUrl, TransKey, OpdsUrl, OpdsUser, OpdsPass, OpdsQuery, Count };
enum class Action {
    None,Home,Open,OpenComic,Guide,Close,SwitchTheme,Keys,More,About,Recent,Remove,Clear,SaveHistory,
    Sidebar,Prev,Next,Page,ZoomIn,ZoomOut,ZoomList,ZoomValue,FitWidth,FitPage,Rotate,
    Bookmark,Hand,Fullscreen,Properties,Search,SearchInput,SearchClear,SearchExit,PrevMatch,NextMatch,
    PickMatch,PickTab,PickPage,DropMark,Restore,Copy,SelectAll,Confirm,Cancel,Password,Reveal,Retry,
    VerticalRail,SideRail,HistoryRail,HorizontalRail,ConfirmURI,
    HomeOverview,HomeLibrary,ImportMenu,ImportFiles,ImportFolder,
    LibSearchInput,LibSearchClear,LibFilterSet,LibSortMenu,LibSortSet,LibSortDir,
    LibSeriesMenu,LibSeriesPick,LibTagMenu,LibTagPick,
    LibBookOpen,LibBookMenu,LibBookFav,LibBookEdit,LibBookRefresh,LibBookReveal,LibBookRemove,
    LibCoverMode,CoverOpen,CoverPick,CoverPan,CoverZoom,CoverReset,CoverScope,CoverApply,CoverClear,
    LibEditFav,LibEditSave,LibClearFilter,
    TypoOpen,TypoScope,TypoTheme,TypoMode,TypoFontMenu,TypoFontPick,
    TypoFontSize,TypoLineHeight,TypoParaSpace,TypoMarginH,TypoMarginV,
    TypoIndent,TypoAlign,TypoVertical,TypoPublisherCss,TypoEmbeddedFonts,TypoReset,
    TypoCustomBg,TypoCustomInk,TypoApplyCustom,TypoScrollRail,
    NotePanel,NoteHighlight,NoteAddOrEdit,NotePageNote,NoteSearchInput,NoteSearchClear,
    NoteFilterColor,NotePick,NoteEditOpen,NoteRecolor,NoteSave,NoteDeleteAsk,NoteDeleteConfirm,
    NoteUndo,NoteExportMenu,NoteExportFormat,
    ComicMenuOpen,ComicModeSet,ComicDirSet,ComicCoverAlone,ComicAutoCrop,
    ComicOriginalToggle,ComicCropSafety,ComicReset,
    StatsOpen,StatsClose,StatsCalPrev,StatsCalNext,StatsCalToday,StatsPickDate,
    StatsGoalStep,StatsExportMenu,StatsExportFormat,StatsResetAsk,StatsResetConfirm,
    StatsToggleHistory,StatsBookOpen,StatsDayBookOpen,
    SyncOpen,SyncModeSet,SyncBrowseFolder,SyncPathInput,SyncUrlInput,SyncUserInput,SyncPassInput,
    SyncRevealPass,SyncTest,SyncNow,SyncCancelOp,SyncDisconnectAsk,SyncDisconnectConfirm,
    SpeechOpen,SpeechStartSelection,SpeechStartPage,SpeechStartBook,SpeechPauseToggle,SpeechStop,
    SpeechPrev,SpeechNext,SpeechContinueToggle,SpeechVoicePrev,SpeechVoiceNext,SpeechRate,
    EnhanceOpen,EnhanceEnable,EnhanceOriginal,EnhancePreset,EnhanceSharp,EnhanceContrast,
    EnhanceAdaptive,EnhanceGray,EnhanceCleanup,
    TranslateOpen,TranslateModeSet,TranslateCapture,TranslatePage,TranslateBlock,TranslateScroll,TranslateSourceSet,TranslateTargetSet,
    TranslateUrlInput,TranslateKeyInput,TranslateRevealKey,TranslateSave,TranslateOffline,
    TranslateOnline,TranslateConfirmSend,TranslateCancel,TranslateCopy,
    OpdsOpen,OpdsLoad,OpdsStop,OpdsInput,OpdsPick,OpdsScroll,OpdsNext,OpdsBack,OpdsChange,OpdsSearch,
    ViewOpen,ViewMode,ViewTurn // ViewTurn: 0 = horizontal page turns, 1 = vertical scrolling
};
struct Hit {
    Rect rect;
    Action act=Action::None;
    wstring tip;
    int arg=0;
    bool enabled=true;
    bool hot(Point p)const{return enabled && rect.has(p);}
};
struct Record {
    fs::path path;
    int page=0,pages=0,rotation=0;
    float fraction=.5f,ratio=1,pan=.5f;
    Zoom zoom=Zoom::Page;
    u64 size=0,stamp=0;
    std::set<int> marks;
    bool comicZip=false;
};
struct FlowBookState {
    TextPos pos;
    vector<FlowBookmark> marks;
    bool hasStyle=false;
    FlowStyle style;
};
enum class ReadMode : int { Standard=0, Novel=1, Comic=2 };
const wchar_t *readModeName(ReadMode m);
// How one book is presented. Typography and page layout preferences are stored apart
// from it, so leaving a reading mode brings back exactly what the reader had set.
struct BookView {
    ReadMode mode=ReadMode::Standard;
    bool picked=false;          // the reader chose a direction for this book
    int flow=-1,novelFlow=-1;   // FlowMode of this book and of its novel mode, -1 inherits
    bool ownNovel=false;        // novel typography was adjusted, otherwise it fits the window
    FlowStyle novel;
    int page=-1;                // PageMode while a reading mode is on, -1 otherwise
    PageMode across=PageMode::Single,down=PageMode::Continuous; // last layout of each direction
    Zoom zoom=Zoom::Page;       // zoom to return to in standard mode
    float ratio=1;
    void normalize();
    bool empty()const{return mode==ReadMode::Standard && !picked && flow<0 && page<0 && !ownNovel;}
};
class Settings {
    fs::path base;
    // The loaded file still uses width-folded keys from an earlier build.
    bool legacyFlowKeys=false,legacyFixedKeys=false;
public:
    explicit Settings(fs::path folder):base(std::move(folder)){}
    bool dark=false,sidebar=true,remember=true;
    FlowStyle globalFlow;
    std::map<wstring,FlowBookState> flowStates; // keyed by flowKey()
    std::map<wstring,FixedPrefs> fixedPrefs;    // keyed by flowKey()
    std::map<wstring,BookView> bookViews;       // keyed by flowKey(), part of the reading history
    vector<Record> items;
    void load();
    bool save()const;
    void loadTypography();
    bool saveTypography()const;
    void loadFixedPrefs();
    bool saveFixedPrefs()const;
    void loadBookViews();
    bool saveBookViews()const;
    BookView bookViewFor(const fs::path &path)const;
    void setBookView(const fs::path &path,const BookView &view);
    // Moves legacy per-book state to its real path when exactly one known book can own it.
    void restorePathKeys(const vector<fs::path> &libraryPaths);
    FixedPrefs fixedPrefsFor(const fs::path &path,exr_format kind)const;
    void setFixedPrefsFor(const fs::path &path,const FixedPrefs &p);
    void resetFixedPrefsFor(const fs::path &path);
    void update(const Record &r);
    int index(const fs::path &path) const;
    wstring flowKey(const fs::path &path)const;
    FlowStyle styleFor(const fs::path &path)const;
    void setStyleFor(const fs::path &path,const FlowStyle &s,bool perBook);
    void resetStyleFor(const fs::path &path,bool perBook);
    FlowBookState *findFlowState(const fs::path &path);
    const FlowBookState *findFlowState(const fs::path &path)const;
    void setFlowPos(const fs::path &path,TextPos pos);
    void setFlowMarks(const fs::path &path,const vector<FlowBookmark> &marks);
    void eraseFlowHistory(const fs::path &path);
    void clearAllFlowHistory();
};
struct LayoutPage {
    double top=0;
    float left=0; // offset from centered spread origin (used by Dual mode)
    float w=0,h=0,scale=1;
    int spread=-1;
};
struct ViewAnchor {
    int page=-1;
    float x=.5f,y=.5f;
};
struct CachedImage {
    Bitmap bitmap;
    u64 stamp=0,cost=0;
    exr_status error=EXR_OK;
    bool nonwhite=false;
    Pixels backing;
    vector<unsigned> rowStarts;
    void keepPixels(Pixels &&source);
    Bitmap restore(Draw &draw)const;
};
struct CachedText {
    shared_ptr<PageText> text;
    u64 stamp=0;
    exr_status error=EXR_OK;
};
struct Caret {
    int page=-1,idx=-1;
    bool valid() const {return page>=0 && idx>=0;}
    auto operator<=>(const Caret &) const=default;
};
struct Selection {
    Caret start,end;
    bool active=false;
};
struct Scroll {
    Rect rail{},thumb{};
    double offset=0,total=0,available=0;
    double limit() const {return max(0.,total-available);}
    double position(float mouse,float grip,bool horizontal=false) const;
};
struct CachedCover {
    Bitmap bitmap;
    u64 stamp=0,cost=0;
    wstring hash;
};
struct UndoPosition {
    double y;float x;int page;
    TextPos text; // Flow pages may move after a layout change.
};

class App {
    HWND hwnd=nullptr;
    HWND edits[int(Edit::Count)]{};
    opds::Panel catalog;
    unsigned opdsTestPort=0;
    opds::Policy sourcePolicy()const{return {quietNative ? opdsTestPort : 0};}
    void paintOpds();
    void resetOpds(bool close);
    bool handleOpds(Action a,int arg);
    bool opdsKey(UINT vk,bool ctrl,bool shift,bool alt,int edit);
    void collectOpds();
    void checkOpds(const fs::path &out,const fs::path &fixtures,const std::function<void(bool,const string&)> &check);
    HFONT editFont=nullptr;
    HBRUSH editBrush=nullptr;
    bool testing=false,quietNative=false,savePending=false,libSavePending=false,noteSavePending=false,statsSavePending=false,suppressEdit=false;
    fs::path testChoice,testSaveChoice;
    vector<fs::path> testImportPaths;
    bool interactive()const{return hwnd && !testing && !quietNative;}
    bool ready=false;
    std::unique_ptr<Worker> worker;
    std::unique_ptr<LibraryWorker> libWorker;
    std::unique_ptr<SyncWorker> syncWorker;
    Settings settings;
    Library library;
    AnnotationStore notes;
    StatsStore stats;
    SyncStore sync;
    EnhanceStore enhanceStore;
    TranslateStore translateStore;
    SpeechStore speechStore;
    fs::path stateDir;
    SyncBackend syncDraftBackend=SyncBackend::Folder;
    bool syncDraftEnabled=false,syncRevealPass=false,syncAllowLoopbackHttp=false;
    u64 syncActiveGen=0;
    wstring syncStatusText;
    string syncSessionEndpoint,syncSessionUser,syncSessionPass; // ephemeral in-memory fallback only
    Rect syncPathEdit{},syncUrlEdit{},syncUserEdit{},syncPassEdit{};
    fs::path testSyncFolderChoice;
    ReadingTracker tracker;
    LocalDate statsMonth{},statsSelected{};
    double statsScrollY=0,statsContentH=0;
    Rect statsBody{};
    bool winActive=true,winMinimized=false;
    NoteFilter noteFilter;
    vector<size_t> noteResults;
    vector<std::pair<wstring,Rect>> pageNoteBadges; // hit rects on screen for page-note badges
    wstring activeNoteId,editingNoteId,deleteNoteId,contextNoteId;
    wstring editingNoteDraft;
    NoteColor editingNoteColor=NoteColor::Yellow;
    NoteColor lastNoteColor=NoteColor::Yellow;
    bool editingNoteIsNew=false,noteJumpPending=false;
    Rect noteSearchEdit{},noteTextEdit{};
    HomeView homeView=HomeView::Overview;
    struct HomeMotion {
        struct Track {float value=0,from=0,to=0;u64 start=0;};
        Track marker,book,primary,cards[3];
        u64 now=0;
        bool animate=false,pending=false;
        float step(Track &track,float target,unsigned ms);
    } motion;
    bool homeAnimations=false,homeTimer=false;
    void setHomeTimer(bool run);
    LibraryQuery libQuery;
    vector<int> libResults;
    std::map<u64,CachedCover> coverCache;
    std::set<u64> coversInView;
    vector<CoverRequest> coverQueue;
    struct CoverDraft {
        Pixels image;
        Bitmap bitmap;
        Rect preview;
        float x=.5f,y=.5f,zoom=1;
        bool series=false;
        wstring error;
        Rect crop()const;
        void pan(float dx,float dy);
        Pixels render()const;
    } coverDraft;
    void paintCoverEditor();
    void chooseCover(const fs::path &preset={});
    bool coverKey(UINT vk,bool shift);
    void applyCover(bool clear);
    u64 focusedBookId=0,menuBookId=0,editBookId=0;
    bool editBookFav=false;
    int libCols=5;
    float libCardW=156,libCoverH=222,libCardH=286,libGapX=20,libGapY=22,libLeft=44;
    double libContentH=0;
    Rect libBody{},libSearchEdit{},metaEdits[5]{};
    Draw d;
    Palette colors=Palette::withTheme(false);
    fs::path guide;
    u64 generation=0,findToken=0,frame=0,relayoutToken=0;
    int wpx=0,hpx=0;
    float W=0,H=0,dpi=1;
    int current=0,markedForDeletion=-1;
    shared_ptr<Book> doc;
    Record record;
    FlowStyle activeFlow;
    vector<FlowBookmark> flowMarks;
    bool reflowing=false,relayoutQueued=false,typoScopeBook=false;
    int fontMenuKind=0; // 0=CJK, 1=Latin
    double typoScrollY=0,typoContentH=0;
    Rect customBgEdit{},customInkEdit{},typoBody{};
    wstring customColorError;
    fs::path assetsFontsDir,sysFontsDir;
    bool flowDoc()const{return doc && !isFixed(doc->kind);}
    bool flowPaged()const{return flowDoc() && activeFlow.mode==FlowMode::Paged;}
    // Use the committed geometry until the worker finishes repagination.
    bool facingFlow()const{return flowPaged() && novelFlow() && doc->flowParams.facing;}
    int flowFirst()const{return facingFlow() ? current - current%2 : current;}
    int flowLast()const{return facingFlow() ? min(flowFirst()+1,doc->total()-1) : current;}
    static constexpr float flowGutter=12.f;
    bool fixedDoc()const{return doc && isFixed(doc->kind);}
    bool fixedPaged()const{return fixedDoc() && (comic.mode==PageMode::Single || comic.mode==PageMode::Dual);}
    bool isDual()const{return fixedDoc() && comic.mode==PageMode::Dual;}
    bool isWebtoon()const{return fixedDoc() && comic.mode==PageMode::Webtoon;}
    bool isRTL()const{return doc && (flowDoc() ? doc->rtl : comic.dir==ReadDir::RTL);}
    FixedPrefs comic;
    vector<Spread> spreads;
    std::map<int,CropBox> crops;
    std::map<int,u64> cropStamps;
    // Milestone 8: speech, translation and scan/comic enhancement state.
    struct SpeechSentence { int page=-1,start=0,end=0; wstring text; };
    enum class SpeechPhase { Idle, Loading, Speaking, Paused, Finished };
    std::unique_ptr<SpeechEngine> speechEngine;
    vector<SpeechVoiceInfo> speechVoices;
    int speechVoiceSel=0,speechRate=0;
    bool speechContinue=true,speechSilent=false;
    SpeechPhase speechPhase=SpeechPhase::Idle;
    vector<SpeechSentence> speechSentences;
    int speechIndex=-1;
    u64 speechSession=0,speechUtt=0,speechActiveUtt=0;
    int speechWantPage=-1,speechAwaitPage=-1,speechNextPage=-1;
    u64 speechAwaitSession=0;
    bool speechAwaitInitial=false,speechAllowContinue=false;
    bool speechWholeBook=false;
    bool speechRestartOnResume=false;
    wstring speechError,speechNote;
    bool enhanceShowOriginal=false;
    u64 enhanceFx=0;
    std::unique_ptr<TranslationWorker> translateWorker;
    OfflineDictionary offlineDict;
    bool offlineLoaded=false;
    int translateMode=0;
    std::vector<wstring> translateBlocks;
    int translateBlock=0;
    bool translatePage=false, translateReviewed=false;
    float translateScroll=0,translateLimit=0;
    u64 translateDocument=0,translateLayout=0;
    Selection translateSelection{};
    int translateWantPage=-1;
    string translatePendingKey;
    wstring translatePendingText;
    wstring translateSource,translateResult,translateError,translateStatus;
    int translateSourcePage=-1,translateSourceLang=0,translateTargetLang=1;
    bool translateBusy=false,translateRevealKey=false;
    u64 translateGen=0,translateActiveGen=0;
    string translateSessionKey,translateSessionEndpoint;
    wstring translatePendingEndpoint,translatePendingOrigin;
    string translatePendingNorm;
    int translatePendingSource=0,translatePendingTarget=1;
    Rect transUrlEdit{},transKeyEdit{};
    int activeSpread()const;
    CropBox effectiveCrop(int page)const;
    void queueCrop(int page,vector<Key> &list);
    void storeCrop(int page,const CropBox &box);
    void applyFixedPrefs(const FixedPrefs &next,bool savePref=true);
    void stepSpread(int dir);
    void toggleSingleMode();
    void toggleDualMode();
    void toggleWebtoonMode();
    void toggleReadDir();
    void toggleAutoCrop();
    void toggleOriginalCrop();
    void stepCropSafety(float delta);
    void paintComicMenuPopup();
    bool handleComicAction(Action act,int arg);
    bool comicKey(UINT vk,bool ctrl,bool shift,bool alt,int edit);
    int pageAtPoint(Point p)const;
    // Reading view: turning direction and the standard, novel and comic modes of this book.
    BookView bookView;
    bool focusSide=false,turnArmed=false,gliding=false;
    float viewX=0,wheelRest=0;
    double glideTo=0,glideAt=0;
    bool focusView()const{return doc && bookView.mode!=ReadMode::Standard;}
    bool novelFlow()const{return flowDoc() && bookView.mode==ReadMode::Novel;}
    bool horizontalView()const{return flowDoc()?flowPaged():fixedPaged();}
    bool sideWanted()const{return focusView()?focusSide:settings.sidebar;}
    bool modeAvailable(ReadMode m)const;
    bool stripComic()const;
    PageMode presetPages(ReadMode m,bool across)const;
    FlowStyle viewFlow(FlowStyle base,const BookView &view,bool side)const;
    FlowStyle activeStyle()const{return viewFlow(settings.styleFor(doc->path),bookView,focusSide);}
    void storeFlowStyle(const FlowStyle &prev);
    void storeFixedPrefs();
    void setReadMode(ReadMode m);
    void setAcross(bool across);
    void spreadExtent(double &top,float &height)const;
    bool spreadOverflows()const;
    void scrollSpread(double dy);
    void scrollBy(double dy);
    void glideStep();
    int wheelTurn(float steps);
    int turnZone(Point p)const;
    void viewButton(Rect r,bool label);
    void toolbarFocus();
    void paintViewPopup();
    bool handleViewAction(Action act,int arg);
    bool viewKey(UINT vk,bool ctrl,bool shift,bool alt,int edit);
    FlowParams currentFlowParams(const FlowStyle &s,ReadMode mode,bool side)const;
    FlowParams currentFlowParams()const{return currentFlowParams(activeFlow,bookView.mode,sideWanted());}
    TextPos pinnedTextPos;
    TextPos currentTextPos()const;
    void scheduleRelayout(bool colorOnly=false,bool immediate=false);
    void applyFlowStyle(const FlowStyle &next,bool savePref=true,bool immediate=false);
    void resetFlowStyle();
    void toggleFlowMode();
    void stepFlowFontSize(int delta);
    void syncFlowMarksPages();
    void commitCustomColors();
    void paintTypographyPopup();
    void paintFontMenuPopup();
    bool handleFlowAction(Action act,int arg);
    bool flowKey(UINT vk,bool ctrl,bool shift,bool alt,int edit);
    void toolbarFlow();
    vector<LayoutPage> pages;
    double totalHeight=0,offsetY=0;
    float widest=0,offsetX=0;
    float sidebarW=0;
    bool visibleSidebar=false;
    Rect viewport{},sideBody{},homeBody{},popupRect{};
    Rect pageEdit{},searchEdit{},passwordEdit{};
    Point popupAt{},mouse{-1,-1},pressedAt{},lastPoint{};
    bool tracking=false,tipReady=false;
    Hit down{};
    Drag drag=Drag::None;
    float dragGrip=0;
    double sidebarY=0,homeY=0,sidebarHeight=0,homeHeight=0;
    std::array<Scroll,4> scrolls{};
    bool busy=false,fullscreen=false,panMode=false,needMark=false;
    fs::path opening;
    wstring lastError,infoTip,uri,query;
    u64 noticeUntil=0;
    Tab tab=Tab::Pages;
    Tab priorTab=Tab::Pages;
    Popup popup=Popup::None;
    bool wrongPass=false,reveal=false;
    int failedCode=0;
    int activeMatch=-1,matchScan=0,matchSkipped=0;
    int matchToRestore=0; // Ordinal for the same query after repagination.
    bool followSearchHit=false; // Move to the result when the scan reaches it.
    bool searching=false,matchCapped=false,findPending=false;
    vector<Match> matches;
    vector<UndoPosition> jumps;
    Selection selection;
    vector<Hit> hits;
    std::map<Key,CachedImage> images;
    std::map<int,int> tileEdges;
    std::map<int,CachedText> texts;
    std::set<Key> inView;
    vector<Key> urgent,render,thumbs,prefetch;
    vector<Rect> marksOnScreen;
    DWORD savedStyle=0;
    WINDOWPLACEMENT savedPlacement{};
    int editSelection=-1;
    bool focusRequested=false;
    bool sidebarWasOpen=true;
    int thumbnailFocus=-1;
    // Core reader state and viewport transformations.
    HWND createMainWindow(HINSTANCE instance);
    void init(HWND w);
    void resize(int width,int height,float scale);
    void redraw();
    void queueSave();
    void queueNotesSave();
    void saveNotes();
    void remember();
    void save();
    wstring currentBookKey()const;
    void syncNotesPages();
    void refreshNotesView();
    bool hasNotesOnPage(int i)const;
    wstring findNoteAt(Point screenPt)const;
    wstring createHighlightFromSelection(NoteColor color,bool openEditor=false);
    wstring createPageNote(int page,bool openEditor=true);
    void openNoteEditor(const wstring &id);
    void commitNoteEditor();
    void askDeleteNote(const wstring &id);
    void confirmDeleteNote();
    void undoDeleteNote();
    void jumpToAnnotation(const wstring &id);
    void focusAnnotation();
    void exportNotesDialog(ExportFormat fmt);
    void annotationsOverlay(int i,Rect r,float scale);
    void notesSidebar(float top);
    void paintNoteEditorPopup();
    void paintDeleteNotePopup();
    void paintExportNotesPopup();
    bool handleNoteAction(Action act,int arg);
    bool noteKey(UINT vk,bool ctrl,bool shift,bool alt,int edit);
    void ensureStatsDates();
    void queueStatsSave();
    void saveStats();
    void syncStatsTimer();
    void statsHeartbeatTick();
    void openStatsView();
    void exportStatsDialog(ExportFormat fmt);
    void selectStatsDate(const LocalDate &d);
    bool handleStatsAction(Action act,int arg);
    bool statsKey(UINT vk,bool ctrl,bool shift,bool alt,int edit);
    void statsHomeView();
    void paintStatsPopup();
    void paintStatsResetPopup();
    void paintStatsExportPopup();
    void paintStatsDashboard(Rect area,bool modal);
    void openSyncDialog();
    void browseSyncFolder();
    void clearSyncSessionSecret();
    bool gatherSyncCredentials(const string &normalizedUrl,const string &username,
                               string &passOut,bool persistOnEnter,bool &usedMemoryOnly,wstring &errOut);
    std::shared_ptr<SyncLocalDraft> captureSyncLocalDraft()const;
    void applySyncResult(const SyncResult &res);
    void collectSync();
    void startSyncAction(bool isTest);
    bool handleSyncAction(Action act,int arg);
    bool syncKey(UINT vk,bool ctrl,bool shift,bool alt,int edit);
    void paintSyncPopup();
    void paintSyncDisconnectPopup();
    // Milestone 8: read-aloud, selection translation and image enhancement.
    void ensureSpeechEngine();
    void openSpeechDialog();
    void openTranslateDialog();
    void openEnhanceDialog();
    void captureTranslateSelection(bool page=false);
    void chooseTranslateBlock(int index);
    bool translationCurrent() const;
    void stopSpeech(bool clearNote=false);
    void startSpeechSelection();
    void startSpeechPage(bool wholeBook);
    void requestSpeechPage(int page);
    void handleSpeechPageText(int page);
    void speakSpeechIndex(int index);
    void speechNextSentence();
    void speechPrevSentence();
    void toggleSpeechPause();
    void appendSpeechSentences(const wstring &text,int page,int baseOffset,vector<SpeechSentence> &out);
    void syncSpeechEngineSettings();
    void collectSpeech();
    void cancelTranslation(bool clearSource=false);
    bool resolveTranslateEndpoint(wstring &normOut,wstring &originOut,wstring &errOut);
    bool resolveTranslateKey(const string &normEndpoint,string &keyOut,bool &usedMemory,wstring &errOut);
    void startOnlineTranslationConfirmed();
    void runOfflineTranslation();
    void collectTranslate();
    EnhanceSettings effectiveEnhance() const;
    void syncEnhanceToWorker();
    void updateEnhance(const EnhanceSettings &next);
    bool copyToClipboard(const wstring &s);
    bool handleMediaAction(Action act,int arg);
    bool mediaKey(UINT vk,bool ctrl,bool shift,bool alt,int edit);
    void paintSpeechPopup();
    void paintEnhancePopup();
    void paintTranslatePopup();
    void paintTranslateConfirmPopup();
    void checkMedia(const fs::path &out,const fs::path &fixtures,std::ostream &log,const std::function<void(bool,const string&)> &check);
    void checkNativeMedia(const fs::path &out,const std::function<void(bool,const string&)> &check);
    void resetDisplay();
    void open(const fs::path &path,const wstring &password={},bool comicOnly=false);
    void opened(shared_ptr<Book> b);
    void closeBook();
    void collect();
    void schedule();
    void forgetImages();
    void trim();
    void recompute();
    ViewAnchor anchor(Point p) const;
    void reflow(Point at,ViewAnchor preserve);
    void reflow();
    float zoomFor(const Paper &p) const;
    float actualRatio() const;
    void zoom(Zoom mode,float ratio,Point at);
    void zoomBy(int dir,Point at);
    void rotate();
    void setOffsets(double y,float x,bool forceSide=false);
    void jump(int page,bool keep=true);
    void restoreJump();
    int pageAt(double y) const;
    int visibleFirst() const;
    Rect paperRect(int page)const;
    Point paperPoint(int page,Point screen)const;
    Point screenPoint(int page,Point native)const;
    Point center()const{return {viewport.cx(),viewport.cy()};}
    void sideFocus();
    void adjustSide(double amount);
    void toggleSide(bool force=false);
    void chooseTab(Tab next);
    void bookmark(int page);
    void beginSearch();
    void find(const wstring &needle);
    void endSearch();
    void goMatch(int index,bool move=true);
    void focusMatch();
    void clearSelection();
    std::optional<Range> selected(int page)const;
    Caret hitText(Point point,bool precise)const;
    const Link* hitLink(Point point)const;
    wstring copiedText()const;
    void copy();
    void selectAll();
    bool chooseWord(Point at);
    void setPopup(Popup p);
    void notice(const wstring &text,unsigned ms=2500);
    void selectFile(bool comicOnly=false);
    void enterFull();
    void toggleTheme();
    void clearFocus();
    void requestEdit(Edit edit);
    void editChanged(int index);
    void commitEdit(int index,bool backwards=false);
    void setEntry(Edit which,const wstring &value);
    wstring getEntry(Edit which)const;
    void syncEdits();
    void fontEdits();
    void wheel(float steps,bool horizontal);
    void pointer(Point p);
    void press(Point p,int button,bool twice=false);
    void release(Point p,int button);
    void doAction(Action act,int arg=0);
    bool key(UINT vk,bool ctrl,bool shift,bool alt,int edit=-1);
    void drop(HDROP files);
    void sendURI();
    Hit hit(Point p)const;
    void track();
    // Rendering. All coordinates in the interface are device-independent.
    void paint(u64 timeMs=0);
    void home();
    void toolbar();
    void sidebar();
    void canvas();
    void footer();
    void thumbnails();
    void textOverlay(int i,Rect r,float scale);
    void pageImage(int i,Rect r);
    void paintPopup();
    void notification();
    // Cover library views, organization, import, and background cache management.
    void homeHeader();
    void dimBackground();
    void panelSurface(Rect r, bool dialog=false);
    void fieldSurface(Rect r, bool focused, bool error=false);
    void libraryView();
    void paintBookCard(int idx,const LibraryItem &item,Rect card,bool focused);
    void paintLibraryPopup();
    void refreshLibraryView(bool resetScroll=false);
    void queueLibSave();
    void saveLibrary();
    void collectLibrary();
    void scheduleCovers();
    void trimCovers();
    void openBookItem(u64 id);
    void importFilesDialog();
    void importFolderDialog();
    void importDropPaths(const vector<fs::path> &paths);
    void applyImport(const vector<fs::path> &files,int skipped,bool capped);
    void startEditBook(u64 id);
    void commitEditBook();
    void revealBookInExplorer(u64 id);
    void focusLibraryCard(int delta);
    void ensureFocusedVisible();
    bool libraryKey(UINT vk,bool ctrl,bool shift,bool alt,int edit);
    bool handleLibraryAction(Action act,int arg,Popup prev);
    void guideArt(Rect r,bool night);
    void addHit(Rect r,Action a,const wstring &tip={},int arg=0,bool enable=true);
    void control(Rect r,Icon icon,Action a,const wstring &tip={},bool selected=false,bool enable=true,
                 int arg=0,float iconSize=20);
    void action(Rect r,const wstring &s,Icon icon,Action a,bool primary=false,int arg=0);
    void menuRow(Rect r,Icon icon,const wstring &s,const wstring &hint,Action a,int arg=0,bool enable=true);
    void scrollBar(int which,Rect track,double offset,double total,double available);
    void paintThumb(int i,Rect r);
    void hotkeys(Rect r);
    void hint();
    void buildWindowTitle();
    bool highlight(Rect r)const;
    bool primaryDown(Rect r)const{return r.has(pressedAt) && down.act!=Action::None && r.has(mouse);}
    CachedImage* want(const Key &key,vector<Key> &list);
    void arrangeOverlay();
    void drawImage(const CachedImage *img,Rect bounds,int angle,float alpha=1);
    void recoverTarget();
    static LRESULT CALLBACK editProcedure(HWND,UINT,WPARAM,LPARAM,UINT_PTR,DWORD_PTR);
    LRESULT handle(UINT,WPARAM,LPARAM);
    static LRESULT CALLBACK windowProcedure(HWND,UINT,WPARAM,LPARAM);
    // Headless acceptance uses the production renderer and input handlers.
    bool settle(unsigned timeout=20000);
    bool settleLibrary(unsigned timeout=25000);
    void shot(const fs::path &out);
    void checkLibrary(const fs::path &out,const fs::path &fixtures,const std::function<void(bool,const string&)> &check);
    void checkFlow(const fs::path &out,const fs::path &fixtures,std::ostream &log,const std::function<void(bool,const string&)> &check);
    void checkNativeFlow(const fs::path &out,const std::function<void(bool,const string&)> &check);
    void checkNotes(const fs::path &out,const fs::path &fixtures,std::ostream &log,const std::function<void(bool,const string&)> &check);
    void checkNativeNotes(const fs::path &out,const std::function<void(bool,const string&)> &check);
    void checkComic(const fs::path &out,const fs::path &fixtures,std::ostream &log,const std::function<void(bool,const string&)> &check);
    void checkStats(const fs::path &out,const fs::path &fixtures,std::ostream &log,const std::function<void(bool,const string&)> &check);
    void checkNativeStats(const fs::path &out,const std::function<void(bool,const string&)> &check);
    void checkSync(const fs::path &out,const fs::path &fixtures,std::ostream &log,const std::function<void(bool,const string&)> &check);
    void checkNativeSync(const fs::path &out,const std::function<void(bool,const string&)> &check);
    void checkNative(const fs::path &fixtures,const std::function<void(bool,const string&)> &check);
    void checkTiles(const fs::path &out,const fs::path &fixtures,const fs::path &sample,int page,
                    std::ostream &log,const std::function<void(bool,const string&)> &check);
public:
    App(fs::path stateDirectory,bool headless=false);
    ~App();
    int run(HINSTANCE instance,const fs::path &openPath);
    int selfTest(const fs::path &folder,const vector<fs::path> &inputs,bool createIcon,const fs::path &fixtures,
                 const fs::path &sample,int page);
};
} // namespace desk
