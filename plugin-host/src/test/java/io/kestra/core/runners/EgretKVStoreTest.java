package io.kestra.core.runners;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.ArrayList;
import java.util.List;

import org.junit.jupiter.api.Test;

import io.kestra.core.storages.kv.KVEntry;
import io.kestra.core.storages.kv.KVMetadata;
import io.kestra.core.storages.kv.KVStoreException;
import io.kestra.core.storages.kv.KVValueAndMetadata;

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

    @Test
    void put_and_delete_record_mutations_for_this_namespace() throws Exception {
        var sink = new ArrayList<EgretKVStore.Mutation>();
        var kv = new EgretKVStore("a.b", List.of(new EgretKVStore.Staged("a.b", "old", 1, null, null)), sink);
        kv.put("k", new KVValueAndMetadata(new KVMetadata("note", (java.time.Instant) null), "v"), true);
        assertTrue(kv.delete("old"));
        assertTrue(!kv.delete("never"));
        assertEquals(List.of("put:k", "delete:old", "delete:never"),
            sink.stream().map(m -> m.op() + ":" + m.key()).toList());
        assertEquals("v", sink.get(0).value());
        assertEquals("note", sink.get(0).description());
        // the run sees its own writes
        assertEquals("v", kv.getValue("k").orElseThrow().value());
        assertTrue(kv.getValue("old").isEmpty());
    }

    @Test
    void put_validates_the_key() {
        var kv = new EgretKVStore("a.b", List.of());
        assertThrows(IllegalArgumentException.class,
            () -> kv.put("", new KVValueAndMetadata(new KVMetadata("d", (java.time.Instant) null), "v"), true));
        assertThrows(IllegalArgumentException.class, () -> kv.delete("-bad"));
    }

    @Test
    void a_put_without_overwrite_of_an_existing_key_throws() {
        var kv = new EgretKVStore("a.b", List.of(new EgretKVStore.Staged("a.b", "k", 1, null, null)));
        assertThrows(KVStoreException.class,
            () -> kv.put("k", new KVValueAndMetadata(null, "v"), false));
    }

    @Test
    void a_write_to_a_namespace_other_than_the_flows_is_refused() {
        var sink = new ArrayList<EgretKVStore.Mutation>();
        var kv = new EgretKVStore("a.b.child", "a.b", List.of(), sink);
        assertThrows(jakarta.validation.ConstraintViolationException.class,
            () -> kv.put("k", new KVValueAndMetadata(null, "v"), true));
        assertThrows(jakarta.validation.ConstraintViolationException.class, () -> kv.delete("k"));
        assertTrue(sink.isEmpty());
    }
}
