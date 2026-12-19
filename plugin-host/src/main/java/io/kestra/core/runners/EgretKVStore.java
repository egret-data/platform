package io.kestra.core.runners;

import java.time.Instant;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.Set;

import jakarta.validation.ConstraintViolationException;

import io.kestra.core.storages.kv.KVEntry;
import io.kestra.core.storages.kv.KVMetadata;
import io.kestra.core.storages.kv.KVStore;
import io.kestra.core.storages.kv.KVStoreException;
import io.kestra.core.storages.kv.KVValue;
import io.kestra.core.storages.kv.KVValueAndMetadata;

/**
 * egret's {@link KVStore} for one namespace: reads are served from the entries egret staged into
 * {@code task.json}'s {@code kv} array before the JVM started. Nothing is read live.
 */
public final class EgretKVStore implements KVStore {

    /** One entry of task.json's {@code kv} array. {@code value} is the JSON-decoded value. */
    public record Staged(String namespace, String key, Object value, String description, Instant expiration) {}

    /**
     * A recorded mutation, collected after run(). {@code op} is "put" or "delete". {@code overwrite} is
     * the flag the plugin passed to put; egret re-checks {@code false} against its live store at write-back.
     */
    public record Mutation(String op, String namespace, String key, Object value, String description,
                           Instant expiration, boolean overwrite) {}

    private final String namespace;
    private final Map<String, Staged> own = new LinkedHashMap<>();
    private final List<Mutation> mutations;
    private final String flowNamespace;
    /** This run's own writes, newest wins; a null value is a delete. */
    private final Map<String, Staged> pending = new HashMap<>();

    public EgretKVStore(String namespace, List<Staged> staged) {
        this(namespace, staged, new ArrayList<>());
    }

    EgretKVStore(String namespace, List<Staged> staged, List<Mutation> sink) {
        this(namespace, namespace, staged, sink);
    }

    /** {@code flowNamespace} is the running flow's own namespace: the only one this store may write. */
    EgretKVStore(String namespace, String flowNamespace, List<Staged> staged, List<Mutation> sink) {
        this.namespace = namespace;
        this.flowNamespace = flowNamespace == null ? namespace : flowNamespace;
        this.mutations = sink;
        for (Staged s : staged) {
            if (s.namespace().equals(namespace)) {
                own.put(s.key(), s);
            }
        }
    }

    @Override
    public String namespace() {
        return namespace;
    }

    @Override
    public Optional<KVEntry> get(String key) {
        return Optional.ofNullable(current(key)).map(EgretKVStore::toEntry);
    }

    @Override
    public Optional<KVValue> getValue(String key) {
        return Optional.ofNullable(current(key)).map(s -> new KVValue(s.value()));
    }

    @Override
    public List<KVEntry> list() {
        Map<String, Staged> now = new LinkedHashMap<>(own);
        pending.forEach((k, v) -> {
            if (v == null) {
                now.remove(k);
            } else {
                now.put(k, v);
            }
        });
        return now.values().stream().map(EgretKVStore::toEntry).toList();
    }

    /** The key as this run sees it: its own pending write over what egret staged. */
    private Staged current(String key) {
        return pending.containsKey(key) ? pending.get(key) : own.get(key);
    }

    static KVEntry toEntry(Staged s) {
        return new KVEntry(s.namespace(), s.key(), null, s.description(), null, null, s.expiration());
    }

    @Override
    public void put(String key, KVValueAndMetadata value, boolean overwrite) {
        validateKey(key);
        requireOwn("put");
        if (!overwrite && current(key) != null) {
            throw new KVStoreException("Cannot set value for key '" + key
                + "'. Key already exists and overwrite is set to `false`.");
        }
        KVMetadata meta = value.metadata();
        Object v = value.value();
        String description = meta == null ? null : meta.getDescription();
        Instant expiration = meta == null ? null : meta.getExpirationDate();
        mutations.add(new Mutation("put", namespace, key, v, description, expiration, overwrite));
        pending.put(key, new Staged(namespace, key, v, description, expiration));
    }

    @Override
    public boolean delete(String key) {
        validateKey(key);
        requireOwn("delete");
        boolean existed = current(key) != null;
        mutations.add(new Mutation("delete", namespace, key, null, null, null, true));
        pending.put(key, null);
        return existed;
    }

    /** Kestra's key rule, refused as egret's own invalid-key failure (KI-369, exit 5). */
    private static void validateKey(String key) {
        try {
            KVStore.validateKey(key);
        } catch (IllegalArgumentException e) {
            throw new EgretInvalidKvKey("invalid KV key: " + e.getMessage());
        }
    }

    /** A flow writes only its own namespace's KV (egret's rule, enforced again on write-back). */
    private void requireOwn(String op) {
        if (!namespace.equals(flowNamespace)) {
            throw new ConstraintViolationException("namespaceKv(\"" + namespace + "\")." + op
                + "(): a flow of namespace '" + flowNamespace + "' may write only its own namespace's KV", Set.of());
        }
    }

    List<Mutation> mutations() {
        return mutations;
    }
}
