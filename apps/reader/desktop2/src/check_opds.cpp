// SPDX-License-Identifier: MIT
#include <winsock2.h>
#include "opds_desktop.h"
#include "app.h"

namespace desk::opds {
namespace {
const string atom = R"(<feed xmlns="http://www.w3.org/2005/Atom" xml:base="/catalog/">
<title>合成目录</title><link rel="next" href="../page2"/>
<entry><title>书目</title><link rel="subsection" type="application/opds+json" href="list"/></entry>
<entry><title>付费</title><link rel="http://opds-spec.org/acquisition" type="application/pdf" href="/buy"><price>1</price></link></entry>
<entry><title>跨站</title><link rel="http://opds-spec.org/acquisition" type="application/pdf" href="//elsewhere.invalid/doc"/></entry>
<entry><title>借阅</title><link rel="http://opds-spec.org/acquisition/borrow" type="application/pdf" href="/borrow"/></entry></feed>)";
const string json = R"({"metadata":{"title":"书目"},"links":[{"rel":"search","href":"/find{?query,page}"}],
"publications":[{"metadata":{"title":{"zh":"月光"},"author":[{"name":"乙"},"丙"]},
"links":[{"rel":"http://opds-spec.org/acquisition/open-access","href":"/book","type":"application/epub+zip"}]},
{"metadata":{"title":"受保护"},"links":[{"rel":"http://opds-spec.org/acquisition","href":"/x","type":"application/pdf","properties":{"indirectAcquisition":[]}}]}]})";
string readFixture(const fs::path &p) {
    std::ifstream in(p, std::ios::binary);
    return {std::istreambuf_iterator<char>(in), {}};
}
class Server {
    WSADATA wsa{};
    SOCKET listener = INVALID_SOCKET;
    std::thread thread;
    std::atomic<bool> quit{false};
    fs::path fixtures;
    void serve(SOCKET s) {
        DWORD ms = 2000;
        setsockopt(s,SOL_SOCKET,SO_RCVTIMEO,reinterpret_cast<char *>(&ms),sizeof(ms));
        setsockopt(s,SOL_SOCKET,SO_SNDTIMEO,reinterpret_cast<char *>(&ms),sizeof(ms));
        string req;
        while (req.find("\r\n\r\n") == string::npos && req.size() < 16384) {
            char buf[2048];
            int n = recv(s, buf, sizeof(buf), 0);
            if (n <= 0) return;
            req.append(buf, size_t(n));
        }
        ++count;
        if (!req.starts_with("GET /") || req.find("Authorization: Basic YTpiYWM=\r\n") == string::npos ||
            req.find("Cookie:") != string::npos) unsafe = true;
        string path = req.substr(4, req.find(' ',4)-4);
        string status = "200 OK", type = "application/atom+xml", body = atom, extra;
        if (path == "/catalog/list") { type = "application/opds+json"; body = json; }
        if (path == "/shelf") { type="application/opds+json"; body=R"({"metadata":{"title":"文学书架"},"publications":[
            {"metadata":{"title":"月光","author":"林清"},"links":[{"rel":"http://opds-spec.org/acquisition","type":"application/epub+zip","href":"/binary"}]},
            {"metadata":{"title":"云上的城","author":"陈南"},"links":[{"rel":"http://opds-spec.org/acquisition","type":"application/pdf","href":"/pdf"}]},
            {"metadata":{"title":"夜航记","author":"丁一"},"links":[{"rel":"http://opds-spec.org/acquisition","type":"application/vnd.comicbook+zip","href":"/cbz"}]}]})"; }
        if (path == "/redirect") { status = "302 Found"; extra = "Location: /unexpected\r\n"; }
        if (path == "/denied") { status = "401 Unauthorized"; body = "sensitive"; }
        if (path == "/reflect") body.replace(body.find("合成目录"), string("合成目录").size(), "YTpiYWM=");
        if (path == "/book") { type = "application/epub+zip"; body = readFixture(fixtures / "sample.epub"); }
        if (path == "/binary") { type = "application/octet-stream"; body = readFixture(fixtures / "sample.epub"); }
        if (path == "/binary-fake") { type = "application/octet-stream"; body = "PK\x03\x04" "fake"; }
        if (path == "/short") body.replace(body.find("合成目录"),string("合成目录").size(),"back");
        if (path == "/password") body.replace(body.find("合成目录"),string("合成目录").size(),"password: bac");
        if (path == "/pdf") { type = "application/pdf"; body = readFixture(fixtures / "pdf-reader-text.pdf"); }
        if (path == "/cbz") { type = "application/vnd.comicbook+zip"; body = readFixture(fixtures / "comic.cbz"); }
        if (path == "/fake") { type = "application/pdf"; body = "%PDF- fake"; }
        if (path == "/zip") { type = "application/zip"; body = "PK"; }
        string size = path == "/large" ? "999999999" : std::to_string(body.size());
        string response = "HTTP/1.1 " + status + "\r\nConnection: close\r\nSet-Cookie: sample=1\r\n" +
            "Content-Disposition: attachment; filename=bad.exe\r\n" + extra +
            "Content-Type: " + type + "\r\nContent-Length: " + size + "\r\n\r\n" + body;
        for (size_t off = 0; off < response.size();) {
            int n = send(s, response.data()+off, int(response.size()-off), 0);
            if (n <= 0) return;
            off += n;
        }
    }
public:
    std::atomic<int> count{0};
    std::atomic<bool> unsafe{false};
    unsigned port = 0;
    bool start(const fs::path &dir) {
        fixtures = dir;
        if (WSAStartup(MAKEWORD(2,2), &wsa)) return false;
        listener = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
        sockaddr_in address{};
        address.sin_family = AF_INET;
        address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
        int n = sizeof(address);
        if (listener == INVALID_SOCKET || bind(listener, reinterpret_cast<sockaddr *>(&address), n) ||
            getsockname(listener, reinterpret_cast<sockaddr *>(&address), &n) || listen(listener, 2)) return false;
        port = ntohs(address.sin_port);
        thread = std::thread([this] {
            while (!quit) {
                SOCKET client = accept(listener, nullptr, nullptr);
                if (client == INVALID_SOCKET) break;
                serve(client);
                closesocket(client);
            }
        });
        return true;
    }
    ~Server() {
        quit = true;
        if (listener != INVALID_SOCKET) closesocket(listener);
        if (thread.joinable()) thread.join();
        if (wsa.wVersion) WSACleanup();
    }
};
} // namespace

void check(const fs::path &out, const fs::path &fixtures, const std::function<void(bool,const string&)> &test) {
    const string base = "https://catalog.invalid:443/a";
    Policy live;
    Page page;
    wstring error;
    test(live.resolve(base,"../a") == base && live.resolve(base,"https://CATALOG.invalid/b").size() &&
         !live.parse("http://127.0.0.1/a") && !live.parse("https://a:b@catalog.invalid/") &&
         !live.parse("https://catalog.invalid/%00") && !live.parse("https://catalog.invalid\\@other/") &&
         live.resolve(base,"//catalog.invalid:444/a").empty() && live.resolve(base,"//catalog.invalid.other/a").empty(),
         "OPDS strict HTTPS origin, forbidden userinfo, controls and port drift");
    test(parseFeed(live,base,atom,page,error) && page.rows.size()==4 && page.rows[0].kind==Kind::Feed &&
         page.rows[0].url.ends_with("/catalog/list") && page.rows[1].url.empty() && page.rows[2].url.empty() &&
         page.rows[3].url.empty() && page.next.ends_with("/page2"),
         "OPDS Atom xml:base, next and restricted, paid and cross-origin entries");
    const string nested = R"(<feed xmlns="http://www.w3.org/2005/Atom" xml:base="/catalog/">
<title type="xhtml"><div xmlns="http://www.w3.org/1999/xhtml">本地<strong>书目</strong></div></title>
<link rel="search" type="application/atom+xml" href="find?q={searchTerms}"/>
<entry><title type="xhtml"><div xmlns="http://www.w3.org/1999/xhtml">书名<img src="/never"/></div></title>
<link rel="http://opds-spec.org/acquisition" href="unknown.epub" type="application/octet-stream"/></entry></feed>)";
    test(parseFeed(live,base,nested,page,error) && page.title==L"本地书目" && page.rows.size()==1 &&
         page.rows[0].title==L"书名" && page.rows[0].kind==Kind::Blocked &&
         queryUrl(live,page,"a b")=="https://catalog.invalid:443/catalog/find?q=a%20b",
         "OPDS nested XHTML titles, relative search with xml:base, reject ambiguous feed type");
    auto foreign = nested;
    foreign.replace(foreign.find("/catalog/"),9,"https://foreign.invalid/");
    test(parseFeed(live,base,foreign,page,error) && page.search.empty() && queryUrl(live,page,"a").empty(),
         "OPDS xml:base cannot move search to another origin");
    test(parseFeed(live,base,json,page,error) && page.rows.size()==2 && page.rows[0].title==L"月光" &&
         page.rows[0].author==L"乙、丙" && page.rows[1].url.empty() &&
         queryUrl(live,page,"中 &").ends_with("?query=%E4%B8%AD%20%26"), "OPDS 2 localized metadata, protected links, encoded search");
    test(!parseFeed(live,base,"<!DOCTYPE feed>"+atom,page,error) && !parseFeed(live,base,atom+"<",page,error) &&
         !parseFeed(live,base,R"({"metadata":{"title":"x","title":"y"},"links":[]})",page,error) &&
         !parseFeed(live,base,string(64,'[')+string(64,']'),page,error) &&
         !parseFeed(live,base,string(maxFeed+1,' '),page,error) && !parseFeed(live,base,json+"\xff",page,error),
         "OPDS reject DTD, malformed input, duplicate keys, depth, byte cap and invalid UTF-8");

    Server server;
    bool started = server.start(fixtures);
    test(started, "OPDS synthetic loopback only");
    if (!started) return;
    Policy policy{server.port};
    auto login = make_shared<Login>();
    login->root = "http://127.0.0.1:" + std::to_string(server.port);
    login->user = "a";
    login->password = "bac";
    std::atomic<bool> cancel{false};
    fs::path data = out / "opds-test";
    // A fresh profile may not have a data folder until the first purchase-free import.
    auto get = [&](string path, Kind kind = Kind::Feed) {
        return fetch(policy,*login,Entry{{},{},login->root+path,kind},data,cancel);
    };
    auto r = get("/root");
    test(r.error.empty() && r.page.rows.size()==4 && server.count==1,"OPDS one explicit GET without prefetch");
    test(get("/short").page.title==L"back" && !get("/password").error.empty() && !get("/reflect").error.empty(),
         "OPDS allow short word overlaps but reject reflected password and Basic payload");
    auto books = get("/catalog/list");
    test(books.error.empty() && books.page.rows.size()==2,"OPDS browse loopback JSON");
    int before = server.count;
    test(!get("/redirect").error.empty() && server.count == before+1 && !get("/large").error.empty() &&
         !get("/reflect").error.empty() && get("/denied").error.find(L"sensitive")==wstring::npos,
         "OPDS no redirects, oversized bodies, reflected credentials or server errors");
    cancel = true;
    before = server.count;
    test(!get("/book",Kind::Epub).error.empty() && server.count == before &&
         !policy.parse("http://127.0.0.1:1/") && !policy.parse(base), "OPDS cancel before sending and pin test authority");
    cancel = false;
    test(!get("/fake",Kind::Pdf).error.empty() && !get("/zip",Kind::Cbz).error.empty(),
         "OPDS reject fake document and generic ZIP");
    if (!fixtures.empty()) {
        test(!get("/binary").error.empty() && !get("/binary",Kind::Pdf).error.empty() &&
             !get("/binary-fake",Kind::Epub).error.empty(), "OPDS octet-stream requires matching signature and SDK validation");
        for (auto [path,kind] : {std::pair{"/book",Kind::Epub},{"/pdf",Kind::Pdf},{"/cbz",Kind::Cbz},{"/binary",Kind::Epub}}) {
            auto result = get(path,kind);
            fs::path file;
            test(result.error.empty() && result.publish(file) && file.parent_path()==data/L"books" &&
                 supported(file) && fs::file_size(file)>0 && !result.publish(file), string("OPDS verified publication once ")+path);
        }
        {
            auto result = get("/pdf",Kind::Pdf);
            fs::path collision;
            for (auto &file : fs::directory_iterator(data/L"books"))
                if (file.path().extension()==L".part") { collision = file.path(); collision.replace_extension(); }
            HANDLE guard = CreateFileW(collision.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, nullptr);
            if (guard != INVALID_HANDLE_VALUE) CloseHandle(guard);
            fs::path path;
            test(guard != INVALID_HANDLE_VALUE && result.pending && !result.publish(path) && fs::file_size(collision)==0,
                 "OPDS simultaneous destination creation cannot overwrite an existing file");
        }
        Worker worker;
        worker.start(nullptr,login,Entry{{},{},login->root+"/book",Kind::Epub},data,policy);
        worker.cancel();
        Result result;
        for (int i=0; i<500 && !worker.take(result); ++i) Sleep(10);
        test(!worker.busy() && !result.pending && !result.error.empty(), "OPDS discard cancelled worker result");
    }
    bool clean = true;
    if (fs::exists(data/L"books"))
        for (auto &file : fs::directory_iterator(data/L"books")) if (file.path().extension()==L".part") clean=false;
    test(clean && !server.unsafe,"OPDS GET only, scoped Basic, no cookies or partial output");
}
} // namespace desk::opds

namespace desk {
void App::checkOpds(const fs::path &out,const fs::path &fixtures,const std::function<void(bool,const string&)> &test) {
    if (testing) {
        init(nullptr);
        resize(1220,790,1);
        paint();
        auto visible = [&](Action action) {
            return std::any_of(hits.begin(),hits.end(),[&](auto &hit){return hit.act==action && hit.enabled;});
        };
        test(visible(Action::OpdsOpen),"OPDS visible home tab");
        doAction(Action::More);
        paint();
        test(visible(Action::OpdsOpen),"OPDS visible in More menu");
        doAction(Action::OpdsOpen);
        shot(out/"opds-connect.png");
        test(popup==Popup::Opds && visible(Action::OpdsLoad),"OPDS menu opens connection panel");
        wstring error;
        opds::parseFeed({},"https://books.example.org/opds",opds::json,catalog.page,error);
        catalog.page.title=L"文学与艺术";
        catalog.page.rows.insert(catalog.page.rows.begin(),{L"新上架",L"本月新书","https://books.example.org/new",opds::Kind::Feed});
        catalog.page.rows.push_back({L"湖畔札记",L"沈青","https://books.example.org/a",opds::Kind::Pdf});
        catalog.page.rows.push_back({L"冬日的电车",L"丁一","https://books.example.org/b",opds::Kind::Cbz});
        catalog.page.next="https://books.example.org/next";
        shot(out/"opds-catalog.png");
        test(visible(Action::OpdsNext) && visible(Action::OpdsPick),"OPDS catalog navigation and available acquisition");
        toggleTheme();
        resize(1200,780,1.5f);
        shot(out/"opds-narrow-dark.png");
        test(catalog.visible>=3 && catalog.queryBox.width()>120 && popupRect.width()<=W,"OPDS narrow high DPI layout");
        return;
    }
    HWND window=createMainWindow(GetModuleHandleW(nullptr));
    test(window && !IsWindowVisible(window) && (GetWindowLongPtrW(edits[int(Edit::OpdsPass)],GWL_STYLE)&ES_PASSWORD),
         "OPDS native password-only field on hidden window");
    if (!window) return;
    auto close=[](HWND h){if(IsWindow(h)) DestroyWindow(h);};
    std::unique_ptr<std::remove_pointer_t<HWND>,decltype(close)> guard(window,close);
    resize(1080,730,1);
    key('B',true,true,false);
    test(popup==Popup::Opds,"OPDS keyboard shortcut");
    setEntry(Edit::OpdsPass,L"temporary");
    SetWindowTextW(edits[int(Edit::OpdsUrl)],L"http://127.0.0.1/");
    doAction(Action::OpdsLoad);
    test(!catalog.worker.busy() && catalog.failed && getEntry(Edit::OpdsPass).empty(),
         "OPDS URL edit clears password and production rejects HTTP before sending");
    key(VK_ESCAPE,false,false,false);
    if (fixtures.empty()) return;
    opds::Server server;
    if (!server.start(fixtures)) { test(false,"OPDS native loopback fixture"); return; }
    opdsTestPort=server.port;
    auto wait = [&] {
        auto end=GetTickCount64()+10000;
        while (catalog.worker.busy() && GetTickCount64()<end) { collectOpds(); Sleep(5); }
        paint();
        return !catalog.worker.busy() && !catalog.failed;
    };
    auto connect = [&](const wchar_t *path) {
        doAction(Action::OpdsOpen);
        setEntry(Edit::OpdsUrl,L"http://127.0.0.1:"+to_wstring(server.port)+path);
        setEntry(Edit::OpdsUser,L"a");
        setEntry(Edit::OpdsPass,L"bac");
        key(VK_RETURN,false,false,false,int(Edit::OpdsPass));
        return wait();
    };
    test(connect(L"/root") && catalog.page.rows.size()==4,"OPDS native manual connect");
    key(VK_DOWN,false,false,false);
    key(VK_RETURN,false,false,false);
    test(wait() && catalog.page.rows.size()==2 && catalog.trail.size()==1,"OPDS keyboard browse selected subsection");
    int before=server.count;
    SetWindowTextW(edits[int(Edit::OpdsQuery)],L"月光");
    paint();
    test(catalog.filtered.size()==1 && server.count==before,"OPDS local filter sends nothing");
    key(VK_RETURN,true,false,false,int(Edit::OpdsQuery));
    test(wait() && catalog.page.url.find("/find?query=")!=string::npos,"OPDS explicit remote search");
    key(VK_LEFT,false,false,true);
    test(wait() && catalog.page.rows.size()==2,"OPDS return to previous catalog");
    doAction(Action::OpdsPick,0);
    doAction(Action::OpdsStop);
    wait();
    test(!doc && library.items.empty() && catalog.failed,"OPDS cancellation leaves shelf empty");
    key(VK_ESCAPE,false,false,false);
    int index=0;
    for (auto kind : {EXR_EPUB,EXR_PDF,EXR_CBZ}) {
        bool ok=connect(L"/shelf") && catalog.page.rows.size()==3;
        if (!ok) { test(false,"OPDS reconnect after cancellation"); break; }
        auto row=catalog.page.rows[index];
        doAction(Action::OpdsPick,index);
        bool opened=wait() && settle(30000) && doc && doc->kind==kind;
        auto *it=library.find(focusedBookId);
        test(opened && it && it->path==doc->path && it->title==row.title && it->author==row.author &&
             !catalog.login && popup==Popup::None && !server.unsafe,
             "OPDS live shelf import and reader open "+std::to_string(index));
        closeBook();
        ++index;
    }
    saveLibrary();
    Library persisted(stateDir);
    persisted.load();
    test(persisted.items.size()==3 && persisted.items.front().title==L"月光" && persisted.items.front().author==L"林清",
         "OPDS persistent local shelf metadata");
}
} // namespace desk
