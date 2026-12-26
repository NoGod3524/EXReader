// SPDX-License-Identifier: MIT
package org.exreader.host;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.Proxy;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Collections;
import java.util.Locale;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;

import javax.net.ssl.SSLException;

import okhttp3.Authenticator;
import okhttp3.Call;
import okhttp3.ConnectionPool;
import okhttp3.CookieJar;
import okhttp3.HttpUrl;
import okhttp3.MediaType;
import okhttp3.OkHttpClient;
import okhttp3.Protocol;
import okhttp3.Request;
import okhttp3.RequestBody;
import okhttp3.Response;
import okhttp3.ResponseBody;

/**
 * Thin OkHttp transport for EXReader 2.0 portable device-snapshot WebDAV sync.
 * Security policy: TLS certificate validation enabled, redirects refused, proxy/cookies/retries
 * disabled, credentials attached strictly to the validated root endpoint, bounded responses, and
 * no secrets ever included in exceptions or logs.
 */
final class V2DavTransport implements ExReader2Core.DavTransport {
    private static final int MAX_XML_BYTES = 4 * 1024 * 1024;
    private static final int MAX_SNAPSHOT_BYTES = 8 * 1024 * 1024;
    private static final String SYNC_ROOT_DIR = "exreader-sync-v2";
    private static final String SYNC_DEVICES_DIR = "devices";
    private static final String SYNC_SNAPSHOT_FILE = "snapshot.json";
    private static final byte[] PROPFIND_BODY = (
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
            + "<d:propfind xmlns:d=\"DAV:\"><d:prop><d:resourcetype/>"
            + "<d:getcontentlength/><d:getetag/></d:prop></d:propfind>")
            .getBytes(StandardCharsets.UTF_8);
    private static final MediaType XML_MEDIA = MediaType.get("application/xml; charset=utf-8");
    private static final MediaType JSON_MEDIA = MediaType.get("application/json; charset=utf-8");

    private final OkHttpClient client;
    private final String expectedRootUrl;
    private final HttpUrl expectedOrigin;
    private final boolean allowLoopbackHttp;
    private final byte[] authorizationUtf8;
    private final AtomicBoolean cancelled = new AtomicBoolean(false);
    private volatile Call activeCall;

    V2DavTransport(String validatedRootUrl, byte[] authorizationHeader, boolean allowLoopbackHttp) {
        if (validatedRootUrl == null || validatedRootUrl.isEmpty()) {
            throw new IllegalArgumentException("WebDAV 地址不能为空");
        }
        String normalized = validatedRootUrl.endsWith("/") ? validatedRootUrl : validatedRootUrl + "/";
        HttpUrl parsed = HttpUrl.parse(normalized);
        if (parsed == null) {
            throw new IllegalArgumentException("WebDAV 地址格式无效");
        }
        boolean allowHttp = allowLoopbackHttp && BuildConfig.DEBUG && isLoopbackHost(parsed.host());
        if (!"https".equalsIgnoreCase(parsed.scheme()) && !allowHttp) {
            throw new IllegalArgumentException("仅允许 HTTPS WebDAV 地址");
        }
        this.expectedRootUrl = normalized;
        this.expectedOrigin = parsed;
        this.allowLoopbackHttp = allowHttp;
        this.authorizationUtf8 = authorizationHeader == null ? null : authorizationHeader.clone();
        this.client = new OkHttpClient.Builder()
                .proxy(Proxy.NO_PROXY)
                .protocols(Collections.singletonList(Protocol.HTTP_1_1))
                .followRedirects(false)
                .followSslRedirects(false)
                .retryOnConnectionFailure(false)
                .authenticator(Authenticator.NONE)
                .proxyAuthenticator(Authenticator.NONE)
                .cookieJar(CookieJar.NO_COOKIES)
                .connectionPool(new ConnectionPool(1, 30, TimeUnit.SECONDS))
                .connectTimeout(15, TimeUnit.SECONDS)
                .readTimeout(25, TimeUnit.SECONDS)
                .writeTimeout(25, TimeUnit.SECONDS)
                .callTimeout(35, TimeUnit.SECONDS)
                .build();
    }

    void cancel() {
        cancelled.set(true);
        Call call = activeCall;
        if (call != null) call.cancel();
    }

    void clearCredentials() {
        if (authorizationUtf8 != null) Arrays.fill(authorizationUtf8, (byte) 0);
        client.connectionPool().evictAll();
        client.dispatcher().executorService().shutdown();
    }

    private static boolean isLoopbackHost(String host) {
        if (host == null) return false;
        String lower = host.toLowerCase(Locale.ROOT);
        return "127.0.0.1".equals(lower) || "localhost".equals(lower) || "::1".equals(lower);
    }

    private void checkActive() throws IOException {
        if (cancelled.get()) throw new IOException("同步已取消");
    }

    private HttpUrl resolveBoundUrl(String rootUrl, String relativePath) throws IOException {
        checkActive();
        if (rootUrl == null || !expectedRootUrl.equals(rootUrl)) {
            throw new IOException("请求地址与已绑定的 WebDAV 端点不一致");
        }
        String candidate = expectedRootUrl + relativePath;
        HttpUrl target = HttpUrl.parse(candidate);
        if (target == null) throw new IOException("WebDAV 目标路径无效");
        if (!target.scheme().equalsIgnoreCase(expectedOrigin.scheme())
                || !target.host().equalsIgnoreCase(expectedOrigin.host())
                || target.port() != expectedOrigin.port()) {
            throw new IOException("拒绝跨源 WebDAV 请求");
        }
        if (!"https".equalsIgnoreCase(target.scheme())
                && !(allowLoopbackHttp && isLoopbackHost(target.host()))) {
            throw new IOException("拒绝非 HTTPS 请求");
        }
        if (!target.encodedPath().startsWith(expectedOrigin.encodedPath())) {
            throw new IOException("拒绝越界 WebDAV 路径");
        }
        return target;
    }

    private Request.Builder baseRequest(HttpUrl url) {
        Request.Builder builder = new Request.Builder()
                .url(url)
                .header("Accept-Encoding", "identity")
                .header("Cache-Control", "no-store");
        if (authorizationUtf8 != null && authorizationUtf8.length > 0) {
            builder.header("Authorization", new String(authorizationUtf8, StandardCharsets.US_ASCII));
        }
        return builder;
    }

    private Response execute(Request request) throws IOException {
        checkActive();
        Call call = client.newCall(request);
        activeCall = call;
        try {
            Response response = call.execute();
            int code = response.code();
            if (code >= 300 && code < 400) {
                response.close();
                throw new IOException("服务器返回重定向（HTTP " + code + "），已出于安全原因拒绝跳转");
            }
            return response;
        } catch (SSLException error) {
            throw new IOException("TLS 证书校验失败，请检查服务器证书");
        } catch (IOException error) {
            if (cancelled.get()) throw new IOException("同步已取消");
            throw error;
        } finally {
            if (activeCall == call) activeCall = null;
        }
    }

    private static String readBoundedUtf8(Response response, int maxBytes) throws IOException {
        ResponseBody body = response.body();
        if (body == null) return "";
        long declared = body.contentLength();
        if (declared > maxBytes) throw new IOException("远端响应超出大小上限");
        try (InputStream input = body.byteStream();
             ByteArrayOutputStream output = new ByteArrayOutputStream()) {
            byte[] buffer = new byte[16384];
            long total = 0;
            int read;
            while ((read = input.read(buffer)) != -1) {
                total += read;
                if (total > maxBytes) throw new IOException("远端响应超出大小上限");
                output.write(buffer, 0, read);
            }
            return new String(output.toByteArray(), StandardCharsets.UTF_8);
        }
    }

    private void requireAuthOrStatus(int code, String action) throws IOException {
        if (code == 401 || code == 403) {
            throw new IOException("凭据无效或无权访问（HTTP " + code + "），请重新输入");
        }
        if (code == 507) {
            throw new IOException("云盘空间不足（HTTP 507）");
        }
        if (code >= 400) {
            throw new IOException(action + "失败（HTTP " + code + "）");
        }
    }

    private void ensureCollection(String rootUrl, String relativeDir) throws IOException {
        HttpUrl url = resolveBoundUrl(rootUrl, relativeDir);
        Request request = baseRequest(url).method("MKCOL", RequestBody.create(new byte[0], null)).build();
        try (Response response = execute(request)) {
            int code = response.code();
            if (code == 200 || code == 201 || code == 204 || code == 405) return;
            requireAuthOrStatus(code, "创建同步目录");
        }
    }

    @Override public String propfind(String rootUrl) throws IOException {
        HttpUrl url = resolveBoundUrl(rootUrl, SYNC_ROOT_DIR + "/" + SYNC_DEVICES_DIR + "/");
        Request request = baseRequest(url)
                .header("Depth", "1")
                .method("PROPFIND", RequestBody.create(PROPFIND_BODY, XML_MEDIA))
                .build();
        try (Response response = execute(request)) {
            int code = response.code();
            if (code == 404) return "";
            if (code == 207 || code == 200) {
                return readBoundedUtf8(response, MAX_XML_BYTES);
            }
            requireAuthOrStatus(code, "读取远端设备列表");
            return "";
        }
    }

    @Override public String getSnapshot(String rootUrl, String deviceId) throws IOException {
        HttpUrl url = resolveBoundUrl(rootUrl,
                SYNC_ROOT_DIR + "/" + SYNC_DEVICES_DIR + "/" + deviceId + "/" + SYNC_SNAPSHOT_FILE);
        Request request = baseRequest(url).get().build();
        try (Response response = execute(request)) {
            int code = response.code();
            if (code == 404) return null;
            if (code >= 200 && code < 300) {
                return readBoundedUtf8(response, MAX_SNAPSHOT_BYTES);
            }
            requireAuthOrStatus(code, "下载远端快照");
            return null;
        }
    }

    @Override public void putSnapshot(String rootUrl, String deviceId, String json) throws IOException {
        byte[] payload = json.getBytes(StandardCharsets.UTF_8);
        if (payload.length > MAX_SNAPSHOT_BYTES) {
            throw new IOException("本机同步快照超出 8 MiB 上限");
        }
        ensureCollection(rootUrl, SYNC_ROOT_DIR + "/");
        ensureCollection(rootUrl, SYNC_ROOT_DIR + "/" + SYNC_DEVICES_DIR + "/");
        ensureCollection(rootUrl, SYNC_ROOT_DIR + "/" + SYNC_DEVICES_DIR + "/" + deviceId + "/");
        HttpUrl url = resolveBoundUrl(rootUrl,
                SYNC_ROOT_DIR + "/" + SYNC_DEVICES_DIR + "/" + deviceId + "/" + SYNC_SNAPSHOT_FILE);
        Request request = baseRequest(url)
                .put(RequestBody.create(payload, JSON_MEDIA))
                .build();
        try (Response response = execute(request)) {
            int code = response.code();
            if (code >= 200 && code < 300) return;
            requireAuthOrStatus(code, "上传本机快照");
        }
    }
}
