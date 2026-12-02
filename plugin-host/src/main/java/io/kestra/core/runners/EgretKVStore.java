package io.kestra.core.runners;

import java.time.Instant;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;

import io.kestra.core.storages.kv.KVEntry;
import io.kestra.core.storages.kv.KVStore;
import io.kestra.core.storages.kv.KVValue;
import io.kestra.core.storages.kv.KVValueAndMetadata;

/**
 * egret's {@link KVStore} for one namespace: reads are served from the entries egret staged into
 * {@code task.json}'s {@code kv} array before the JVM started. Nothing is read live.
 */
public final class EgretKVStore implements KVStore {

    /** One entry of task.json's {@code kv} array. {@code value} is the JSON-decoded value. */
    public record Staged(String namespace, String key, Object value, String description, Instant expiration) {}

    /** A recorded mutation, collected after run(). {@code op} is "put" or "delete". */
    public record Mutation(String op, String namespace, String key, Object value, String description,
                           Instant expiration) {}

    private final String namespace;
    private final Map<String, Staged> own = new LinkedHashMap<>();
    private final List<Mutation> mutations;

    public EgretKVStore(String namespace, List<Staged> staged) {
        this(namespace, staged, new ArrayList<>());
    }

    EgretKVStore(String namespace, List<Staged> staged, List<Mutation> sink) {
        this.namespace = namespace;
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
        return Optional.ofNullable(own.get(key)).map(EgretKVStore::toEntry);
    }

    @Override
    public Optional<KVValue> getValue(String key) {
        return Optional.ofNullable(own.get(key)).map(s -> new KVValue(s.value()));
    }

    @Override
    public List<KVEntry> list() {
        return own.values().stream().map(EgretKVStore::toEntry).toList();
    }

    static KVEntry toEntry(Staged s) {
        return new KVEntry(s.namespace(), s.key(), null, s.description(), null, null, s.expiration());
    }

    // put/delete: Task 2.
    @Override
    public void put(String key, KVValueAndMetadata value, boolean overwrite) {
        throw new UnsupportedOperationException("Task 2");
    }

    @Override
    public boolean delete(String key) {
        throw new UnsupportedOperationException("Task 2");
    }

    List<Mutation> mutations() {
        return mutations;
    }
}
