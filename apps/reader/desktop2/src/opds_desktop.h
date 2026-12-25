// SPDX-License-Identifier: MIT
#pragma once
#include "reader.h"

namespace desk::opds {
constexpr size_t maxFeed = 2 * 1024 * 1024, maxBook = 96 * 1024 * 1024;
constexpr UINT readyMessage = WM_APP + 9;
enum class Kind { Feed, Epub, Pdf, Cbz, Blocked };
struct Entry {
    wstring title, author;
    string url;
    Kind kind = Kind::Blocked;
};
struct Page {
    string url, next, search, searchBase;
    wstring title;
    vector<Entry> rows;
};
struct Endpoint {
    string host, target;
    unsigned port = 443;
    bool secure = true;
    bool same(const Endpoint &b) const {
        return secure == b.secure && port == b.port && host == b.host;
    }
};
// The UI always uses port 0. Tests provide their ephemeral listener port and
// pin ALL requests (including absolute links) to that exact loopback origin.
struct Policy {
    unsigned testPort = 0;
    std::optional<Endpoint> parse(const string &url) const;
    string resolve(const string &base, const string &href) const;
};
string queryUrl(const Policy &policy, const Page &page, const string &terms);
bool parseFeed(const Policy &, const string &url, const string &body, Page &, wstring &error);
struct Login {
    string root, user, password;
    Login() = default;
    Login(const Login &) = delete;
    Login &operator=(const Login &) = delete;
    ~Login();
};
struct Result {
    Page page;
    Entry entry;
    wstring error;
    // Staged downloads self-delete on cancellation or stale completion.
    shared_ptr<class Download> pending;
    bool publish(fs::path &path);
};
Result fetch(const Policy &, const Login &, const Entry &, const fs::path &data,
             const std::atomic<bool> &cancel);
class Worker {
    std::thread thread;
    std::atomic<bool> stopped{false}, ready{false};
    Result result;
public:
    ~Worker();
    void start(HWND, shared_ptr<const Login>, Entry, fs::path data, Policy policy = {});
    bool busy() const { return thread.joinable(); }
    void cancel() { stopped = true; }
    bool take(Result &);
};
void check(const fs::path &, const fs::path &, const std::function<void(bool,const string&)> &);
struct Panel {
    Rect urlBox, userBox, passwordBox, queryBox;
    shared_ptr<Login> login;
    Page page;
    vector<string> trail;
    Worker worker;
    wstring status, filter;
    int offset = 0, visible = 1, selected = -1;
    vector<int> filtered;
    bool back = false, failed = false, discard = false;
};
} // namespace desk::opds
