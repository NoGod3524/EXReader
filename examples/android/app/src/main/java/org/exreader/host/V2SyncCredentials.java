// SPDX-License-Identifier: MIT
package org.exreader.host;

import android.content.Context;
import android.util.Base64;

import org.exreader.credentials.CredentialStore;

import java.nio.charset.StandardCharsets;
import java.util.Arrays;

/**
 * Endpoint- and username-bound credential helper over Android Keystore {@link CredentialStore}.
 * Keeps optional in-memory-only credentials strictly outside disk storage and never logs secrets.
 */
final class V2SyncCredentials {
    private static final String NAMESPACE = "org.exreader.reader.sync2";

    private final CredentialStore store;
    private String boundAccountId = "";
    private String boundEndpoint = "";
    private String boundUsername = "";
    private byte[] memoryAuthorization;

    V2SyncCredentials(Context context) {
        this.store = CredentialStore.open(context, NAMESPACE);
    }

    static byte[] buildBasicAuth(String username, char[] password) {
        if (username == null || username.indexOf(':') >= 0
                || username.indexOf('\r') >= 0 || username.indexOf('\n') >= 0
                || username.indexOf('\0') >= 0) {
            throw new IllegalArgumentException("用户名包含不支持的字符");
        }
        byte[] userBytes = username.getBytes(StandardCharsets.UTF_8);
        byte[] passBytes = new String(password).getBytes(StandardCharsets.UTF_8);
        byte[] pair = new byte[userBytes.length + 1 + passBytes.length];
        System.arraycopy(userBytes, 0, pair, 0, userBytes.length);
        pair[userBytes.length] = ':';
        System.arraycopy(passBytes, 0, pair, userBytes.length + 1, passBytes.length);
        byte[] encoded = Base64.encode(pair, Base64.NO_WRAP);
        byte[] prefix = "Basic ".getBytes(StandardCharsets.US_ASCII);
        byte[] header = new byte[prefix.length + encoded.length];
        System.arraycopy(prefix, 0, header, 0, prefix.length);
        System.arraycopy(encoded, 0, header, prefix.length, encoded.length);
        Arrays.fill(userBytes, (byte) 0);
        Arrays.fill(passBytes, (byte) 0);
        Arrays.fill(pair, (byte) 0);
        Arrays.fill(encoded, (byte) 0);
        return header;
    }

    synchronized int save(String accountId, String normalizedEndpoint, String username,
                          byte[] authorization, boolean persistKeystore) {
        if (!CredentialStore.validAccountId(accountId)
                || normalizedEndpoint == null || normalizedEndpoint.isEmpty()
                || authorization == null || authorization.length == 0
                || authorization.length > CredentialStore.SECRET_MAX) {
            return CredentialStore.ARGUMENT;
        }
        // Always clear previous memory secret if endpoint or username changed.
        if (!boundEndpoint.equals(normalizedEndpoint) || !boundUsername.equals(username)) {
            clearMemory();
        }
        if (persistKeystore) {
            if (store == null) return CredentialStore.UNAVAILABLE;
            int status = store.put(accountId, authorization);
            if (status != CredentialStore.OK) return status;
        } else if (store != null && !boundAccountId.isEmpty() && boundAccountId.equals(accountId)) {
            // Best-effort remove stale keystore entry when switching to memory-only.
            store.delete(accountId);
        }
        clearMemory();
        boundAccountId = accountId;
        boundEndpoint = normalizedEndpoint;
        boundUsername = username == null ? "" : username;
        memoryAuthorization = authorization.clone();
        return CredentialStore.OK;
    }

    synchronized byte[] load(String accountId, String normalizedEndpoint, String username) {
        if (normalizedEndpoint == null || normalizedEndpoint.isEmpty()) {
            throw new IllegalStateException("请先配置 HTTPS WebDAV 地址");
        }
        String user = username == null ? "" : username;
        if (memoryAuthorization != null
                && boundAccountId.equals(accountId)
                && boundEndpoint.equals(normalizedEndpoint)
                && boundUsername.equals(user)) {
            return memoryAuthorization.clone();
        }
        if (store == null || !CredentialStore.validAccountId(accountId)) {
            throw new IllegalStateException("请输入云盘凭据");
        }
        byte[] buffer = new byte[CredentialStore.SECRET_MAX];
        int[] length = {0};
        int status = store.get(accountId, buffer, length);
        if (status != CredentialStore.OK) {
            Arrays.fill(buffer, (byte) 0);
            if (status == CredentialStore.NOT_FOUND) {
                throw new IllegalStateException("请输入云盘凭据");
            }
            if (status == CredentialStore.UNAVAILABLE) {
                throw new IllegalStateException("安全凭据存储暂不可用，请解锁设备或选择仅本次使用");
            }
            throw new IllegalStateException("安全凭据读取失败，请重新输入");
        }
        byte[] result = Arrays.copyOf(buffer, length[0]);
        Arrays.fill(buffer, (byte) 0);
        return result;
    }

    synchronized void forget(String accountId) {
        clearMemory();
        if (store != null && CredentialStore.validAccountId(accountId)) {
            store.delete(accountId);
        }
    }

    synchronized void clearMemory() {
        if (memoryAuthorization != null) {
            Arrays.fill(memoryAuthorization, (byte) 0);
            memoryAuthorization = null;
        }
        boundAccountId = "";
        boundEndpoint = "";
        boundUsername = "";
    }
}
