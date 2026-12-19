package io.kestra.core.runners;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.List;
import java.util.Map;
import java.util.Set;

import org.junit.jupiter.api.Test;

import io.kestra.core.exceptions.IllegalVariableEvaluationException;

/** The host's {@code render*} is Kestra's real {@link VariableRenderer} over the variable snapshot. */
class ShimRunContextRenderTest {
    private static ShimRunContext ctx() {
        return ShimRunContext.forTest(
            Map.of("inputs", Map.of("name", "alice"), "vars", Map.of("n", 3)),
            EgretVariableRenderer.build());
    }

    @Test
    void the_wired_renderer_evaluates_an_expression() throws Exception {
        // Task 0 F7: the oracle never called the real render(); prove the wiring evaluates.
        assertEquals("2", ctx().render("{{ 1 + 1 }}"));
    }

    @Test
    void render_typed_and_null_inputs() throws Exception {
        var ctx = ctx();
        assertEquals(2L, ctx.renderTyped("{{ 1 + 1 }}"));
        assertEquals(null, ctx.render((String) null));
        assertEquals(null, ctx.renderTyped(null));
    }

    @Test
    void renders_over_the_snapshot_and_merges_extra_vars() throws Exception {
        var ctx = ctx();
        assertEquals("hi alice", ctx.render("hi {{ inputs.name }}"));
        assertEquals("n=3", ctx.render("n={{ vars.n }}"));
        // per-row: extra variables win and are visible
        assertEquals("X-alice",
            ctx.render("{{ row.col }}-{{ inputs.name }}", Map.of("row", Map.of("col", "X"))));
        assertEquals("bob", ctx.render("{{ inputs.name }}", Map.of("inputs", Map.of("name", "bob"))));
    }

    @Test
    void a_brace_free_value_renders_to_itself() throws Exception {
        assertEquals("SELECT 1", ctx().render("SELECT 1"));
    }

    @Test
    void list_set_and_map_variants() throws Exception {
        var ctx = ctx();
        assertEquals(List.of("alice", "lit"), ctx.render(List.of("{{ inputs.name }}", "lit")));
        assertEquals(Set.of("alice"), ctx.render(Set.of("{{ inputs.name }}")));
        assertEquals(Map.of("k", "3"), ctx.renderMap(Map.of("{{ 'k' }}", "{{ vars.n }}")));
        assertEquals(Map.of("k", "alice"), ctx.render(Map.<String, Object>of("k", "{{ inputs.name }}")));
        assertEquals(List.of("X"), ctx.render(List.of("{{ x }}"), Map.of("x", "X")));
    }

    @Test
    void an_undefined_variable_throws() {
        var ctx = ShimRunContext.forTest(Map.of(), EgretVariableRenderer.build());
        assertThrows(IllegalVariableEvaluationException.class, () -> ctx.render("{{ missing.x }}"));
    }

    @Test
    void secret_in_a_host_render_is_refused_with_a_dedicated_reason() {
        var ctx = ctx();
        var e = assertThrows(IllegalVariableEvaluationException.class,
            () -> ctx.render("{{ secret('top-secret-key-name') }}"));
        assertEquals(6, EgretPluginHost.exitCodeFor(e), e.toString());
        var messages = new java.util.ArrayList<String>();
        for (Throwable t = e; t != null; t = t.getCause()) {
            messages.add(String.valueOf(t.getMessage()));
        }
        var all = String.join(" | ", messages);
        assertTrue(all.contains("secret(): a plugin host render has no secret source; egret "
            + "resolves secret() in its pre-render (plugin host \u00a73.1)"), all);
        // the dedicated refusal names no argument and echoes no secret
        for (String m : messages) {
            assertFalse(m.contains("top-secret-key-name"), m);
        }
    }

    @Test
    void matches_kestra_on_a_filter_and_a_raw_region() throws Exception {
        // Rows borrowed from oracle/corpus.json: a Pebble filter, and Kestra's raw-region handling.
        var ctx = ctx();
        assertEquals("A", ctx.render("{{ 'a' | upper }}"));
        assertEquals("See some code {{ var }}",
            ctx.render("See some code {% raw %}{{ var }}{% endraw %}", Map.of("var", "V")));
    }
}
