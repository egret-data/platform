package io.kestra.core.runners;

/**
 * An invalid KV key written through {@code namespaceKv()}: {@code KVStore.validateKey} refused it.
 *
 * <p>Its own host exit code ({@link EgretPluginHost#EXIT_INVALID_KV_KEY}), so egret reports the
 * dedicated validation refusal instead of the generic plugin failure (KI-369). It extends
 * {@link IllegalArgumentException} so a plugin catching Kestra's own exception type still sees it.
 */
public class EgretInvalidKvKey extends IllegalArgumentException {
    public EgretInvalidKvKey(String why) {
        super(why);
    }
}
