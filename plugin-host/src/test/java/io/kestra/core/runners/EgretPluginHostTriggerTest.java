package io.kestra.core.runners;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.PrintStream;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Map;
import java.util.Optional;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import com.fasterxml.jackson.databind.ObjectMapper;

import io.kestra.core.models.Label;
import io.kestra.core.models.conditions.ConditionContext;
import io.kestra.core.models.executions.ExecutionTrigger;
import io.kestra.core.models.triggers.AbstractTrigger;
import io.kestra.core.models.triggers.PollingTriggerInterface;
import io.kestra.core.models.triggers.RealtimeTriggerInterface;
import io.kestra.core.models.triggers.TriggerContext;
import io.kestra.core.models.triggers.TriggerEvaluationResult;

/** #18d-1: the {@code evaluate-trigger} host mode, driven with pure-JVM stub triggers. */
class EgretPluginHostTriggerTest {
    private static final ObjectMapper MAPPER = new ObjectMapper();

    @TempDir
    Path tmp;

    /** Fires with outputs and a label unless {@code properties.fire} is false; records what it saw. */
    static class FiringTrigger extends AbstractTrigger implements PollingTriggerInterface {
        @Override
        public java.time.Duration getInterval() {
            return java.time.Duration.ofSeconds(30);
        }

        static volatile Object logFile = "unset";
        static volatile String triggerExecutionId;
        static volatile String flowId;

        @Override
        public Optional<TriggerEvaluationResult> eval(ConditionContext cc, TriggerContext tc) throws Exception {
            URI logFileUri = cc.getRunContext().logFileURI();
            logFile = logFileUri;
            triggerExecutionId = cc.getRunContext().getTriggerExecutionId();
            flowId = cc.getFlow().getId();
            if (tc.getTriggerId().equals("quiet")) {
                return Optional.empty();
            }
            ExecutionTrigger et = ExecutionTrigger.of(this, Map.of("rows", List.of(Map.of("a", 1)), "size", 1), logFileUri);
            return Optional.of(new TriggerEvaluationResult("exec-1", null, et, List.of(new Label("k", "v")), null, null, null));
        }
    }

    static class ThrowingTrigger extends AbstractTrigger implements PollingTriggerInterface {
        @Override
        public java.time.Duration getInterval() {
            return java.time.Duration.ofSeconds(30);
        }

        @Override
        public Optional<TriggerEvaluationResult> eval(ConditionContext cc, TriggerContext tc) {
            throw new IllegalStateException("boom");
        }
    }

    /** Needs a provider egret lacks: the shim throws EgretUnsupported, which maps to exit 4. */
    static class NeedsUnprovidedTrigger extends AbstractTrigger implements PollingTriggerInterface {
        @Override
        public java.time.Duration getInterval() {
            return java.time.Duration.ofSeconds(30);
        }

        @Override
        public Optional<TriggerEvaluationResult> eval(ConditionContext cc, TriggerContext tc) throws Exception {
            throw new EgretUnsupported("needs something unprovided");
        }
    }

    static class RealtimeTrigger extends AbstractTrigger implements RealtimeTriggerInterface {
    }

    record Result(int exit, String stdout, String outputs) {
        @SuppressWarnings("unchecked")
        Map<String, Object> trigger() throws IOException {
            List<String> lines = outputs.lines().toList();
            assertEquals(1, lines.size(), "exactly one trigger marker in: " + outputs);
            String body = lines.getFirst();
            assertTrue(body.startsWith("::{\"trigger\":") && body.endsWith("}::"), body);
            Map<String, Object> m = MAPPER.readValue(body.substring(2, body.length() - 2), Map.class);
            return (Map<String, Object>) m.get("trigger");
        }
    }

    private Result evaluate(AbstractTrigger trigger, String triggerId) {
        Map<String, Object> doc = Map.of(
            "type", trigger.getClass().getName(),
            "variables", Map.of("vars", Map.of("a", 1)),
            "triggerContext", Map.of(
                "triggerId", triggerId,
                "namespace", "ns",
                "flowId", "flow",
                "date", "2026-12-02T10:00:00Z"),
            "flow", Map.of("namespace", "ns", "id", "flow"));
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        ByteArrayOutputStream outputs = new ByteArrayOutputStream();
        int exit;
        try (PrintStream o = new PrintStream(out, true, StandardCharsets.UTF_8);
             PrintStream m = new PrintStream(outputs, true, StandardCharsets.UTF_8)) {
            exit = EgretPluginHost.evaluateTrigger(trigger, doc, o, m);
        }
        return new Result(exit, out.toString(StandardCharsets.UTF_8), outputs.toString(StandardCharsets.UTF_8));
    }

    @Test
    @SuppressWarnings("unchecked")
    void evaluate_trigger_emits_fired_true_with_outputs_and_labels() throws Exception {
        Result r = evaluate(new FiringTrigger(), "t1");

        assertEquals(0, r.exit(), r.stdout());
        Map<String, Object> trigger = r.trigger();
        assertEquals(true, trigger.get("fired"));
        Map<String, Object> outputs = (Map<String, Object>) trigger.get("outputs");
        assertEquals(1, outputs.get("size"));
        assertEquals(List.of(Map.of("key", "k", "value", "v")), trigger.get("labels"));
    }

    @Test
    void the_two_runcontext_gaps_are_closed_in_trigger_mode() {
        evaluate(new FiringTrigger(), "t1");

        assertNull(FiringTrigger.logFile, "logFileURI() is null in trigger mode, it does not throw");
        assertTrue(FiringTrigger.triggerExecutionId != null && !FiringTrigger.triggerExecutionId.isBlank());
        assertEquals("flow", FiringTrigger.flowId);
    }

    @Test
    void evaluate_trigger_emits_fired_false_when_the_poll_returns_nothing() throws Exception {
        Result r = evaluate(new FiringTrigger(), "quiet");

        assertEquals(0, r.exit(), r.stdout());
        assertEquals(Map.of("fired", false), r.trigger());
    }

    @Test
    void the_marker_is_not_masked() throws Exception {
        Masker.set(List.of("v"));
        try {
            Result r = evaluate(new FiringTrigger(), "t1");
            assertEquals(0, r.exit(), r.stdout());
            assertEquals(List.of(Map.of("key", "k", "value", "v")), r.trigger().get("labels"));
        } finally {
            Masker.set(List.of());
        }
    }

    @Test
    void a_realtime_trigger_is_refused_with_exit_2() throws Exception {
        Result r = evaluate(new RealtimeTrigger(), "t1");

        assertEquals(2, r.exit());
        assertTrue(r.stdout().contains("realtime plugin triggers are not supported; polling only"), r.stdout());
        assertEquals("", r.outputs());
    }

    @Test
    void a_throwing_trigger_exits_3() {
        Result r = evaluate(new ThrowingTrigger(), "t1");

        assertEquals(3, r.exit());
        assertTrue(r.stdout().contains("boom"), r.stdout());
        assertEquals("", r.outputs());
    }

    @Test
    void a_trigger_needing_something_unprovided_exits_4() {
        Result r = evaluate(new NeedsUnprovidedTrigger(), "t1");

        assertEquals(4, r.exit(), r.stdout());
    }

    @Test
    void the_file_mode_refuses_a_missing_type_with_exit_2() throws Exception {
        Path file = tmp.resolve("task.json");
        Files.writeString(file, "{\"properties\":{}}");
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        ByteArrayOutputStream outputs = new ByteArrayOutputStream();
        int exit;
        try (PrintStream o = new PrintStream(out, true, StandardCharsets.UTF_8);
             PrintStream m = new PrintStream(outputs, true, StandardCharsets.UTF_8)) {
            exit = EgretPluginHost.evaluateTrigger(file, o, m);
        }

        assertEquals(2, exit);
        assertTrue(out.toString(StandardCharsets.UTF_8).contains("task.json has no"));
    }
}
