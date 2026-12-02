package io.kestra.core.runners;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.List;

import org.junit.jupiter.api.Test;

import io.kestra.core.storages.kv.KVEntry;

class EgretKVStoreTest {

    @Test
    void serves_staged_entries_for_its_namespace() throws Exception {
        var entries = List.of(
            new EgretKVStore.Staged("a.b", "greeting", "hello", null, null),
            new EgretKVStore.Staged("a.b", "count", 3, null, null),
            new EgretKVStore.Staged("a.b.child", "x", "y", null, null));
        var kv = new EgretKVStore("a.b", entries);

        assertEquals("a.b", kv.namespace());
        assertEquals("hello", kv.getValue("greeting").orElseThrow().value());
        assertTrue(kv.get("count").isPresent());
        assertTrue(kv.getValue("missing").isEmpty());
        assertEquals(List.of("count", "greeting"),
            kv.list().stream().map(KVEntry::key).sorted().toList());
    }
}
