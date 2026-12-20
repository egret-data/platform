package io.kestra.core.runners;

import java.io.FileDescriptor;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.io.PrintStream;
import java.net.URI;
import java.net.URISyntaxException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.time.ZonedDateTime;
import java.util.ArrayList;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.Set;
import java.util.TreeMap;
import java.util.zip.ZipEntry;
import java.util.zip.ZipFile;

import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

import com.fasterxml.jackson.core.type.TypeReference;
import com.fasterxml.jackson.databind.ObjectMapper;
import com.fasterxml.jackson.databind.SerializationFeature;

import io.kestra.core.docs.JsonSchemaGenerator;
import io.kestra.core.models.tasks.ExecutableTask;
import io.kestra.core.models.tasks.FlowableTask;
import io.kestra.core.models.tasks.Output;
import io.kestra.core.models.tasks.RunnableTask;
import io.kestra.core.models.tasks.Task;
import io.kestra.core.models.conditions.ConditionContext;
import io.kestra.core.models.flows.Flow;
import io.kestra.core.models.flows.State;
import io.kestra.core.models.triggers.AbstractTrigger;
import io.kestra.core.models.triggers.Backfill;
import io.kestra.core.models.triggers.PollingTriggerInterface;
import io.kestra.core.models.triggers.RealtimeTriggerInterface;
import io.kestra.core.models.triggers.TriggerContext;
import io.kestra.core.models.triggers.TriggerEvaluationResult;
import io.kestra.core.plugins.DefaultPluginRegistry;
import io.kestra.core.serializers.JacksonMapper;
import io.kestra.core.utils.IdUtils;
import jakarta.validation.ConstraintViolationException;

/**
 * egret's Kestra plugin host (W5b spec §3). One JVM runs one task:
 *
 * <pre>
 * java -Xmx&lt;heap&gt; -cp '/opt/egret-plugin-host/lib/*:/opt/egret-plugin-host/plugins/*' \
 *      io.kestra.core.runners.EgretPluginHost run &lt;path-to-task.json&gt;
 * task.json = {"type": "&lt;FQCN without kestra.&gt;", "properties": {…rendered…}, "mask": ["…"],
 *              "storage": {"&lt;kestra:// uri&gt;": ".egret/storage/&lt;n&gt;"}, "baseUri": "kestra:///…/",
 *              "maxTaskBytes": n, "context": {"namespace", "flowId", "executionId", "taskId", "taskRunId"},
 *              "namespaceFiles": [{"uri", "namespace", "path", "revision", "size", "staged"}]}
 *             (storage to context: W9a spec §5; a run with no internal storage has no baseUri;
 *             namespaceFiles: W9b spec §10, the namespace files egret staged because a property named
 *             them whole, which storage().namespace(ns) reads -- 2026-10-06)
 * stdout    = "&lt;LEVEL&gt; &lt;message&gt;" lines; one "::{"outputs": {…}}::" on success;
 *             one "::{"egretFailure": {"code": n, "message": "…"}}::" before a non-zero exit
 * exit      = 0 ok | 2 refused/invalid | 3 plugin threw | 4 needs what egret does not provide
 *           | 5 invalid KV key | 6 secret() in a host render
 *             (a plugin's localPath() or sdk(); namespaceKv() is bridged since #18a;
 *             Kestra's secret key or services; namespace files are provided since
 *             W9b, 2026-10-06, read-only)
 * SIGTERM   = the shutdown hook calls task.kill(), waits for run() up to EGRET_KILL_WAIT_MS, exits
 *
 * java … EgretPluginHost describe &lt;plugins-dir&gt;   -&gt; catalog.json on stdout
 * </pre>
 *
 * <p><b>Masking</b> (W5b fix round 1, I1): {@code run} replaces stdout and stderr with
 * {@link MaskingOutputStream}s before it reads {@code task.json}, and {@code mask} lists the secret
 * values egret resolved into the properties. Every line either stream carries -- the plugin's log, a
 * stack trace, the {@code egretFailure} marker -- has each of them replaced by {@code ******} before
 * it leaves the JVM; the failure message is masked before it is JSON-encoded. The outputs marker is
 * the one line left as it is ({@link #outputsLine}).
 */
public final class EgretPluginHost {
    static final String KESTRA_VERSION = "2.0.0-rc13";
    static final int EXIT_OK = 0;
    static final int EXIT_REFUSED = 2;
    static final int EXIT_PLUGIN_THREW = 3;
    static final int EXIT_NEEDS_W9 = 4;
    static final int EXIT_INVALID_KV_KEY = 5;
    static final int EXIT_SECRET_IN_RENDER = 6;
    static final int MAX_FAILURE_BYTES = 4096;
    /** grace 15 s (workflow.plugin_host.kill_grace_s) − 2 s, when EGRET_KILL_WAIT_MS is unset. */
    static final long DEFAULT_KILL_WAIT_MS = 13_000;

    /** The JDBC plugins' pool switch, forced off by {@link #load}. */
    static final String CONNECTION_POOLING = "connectionPooling";

    private static final Logger HOST_LOG = LoggerFactory.getLogger("egret.host");
    private static final ObjectMapper MAPPER = JacksonMapper.ofJson();
    private static final TypeReference<Map<String, Object>> MAP = new TypeReference<>() {};

    /**
     * Task classes egret ports natively that {@link #describe} must never put in the catalog, so a
     * native type never runs in the JVM. It is a guard, not a mirror of
     * {@code spec::registry::TASK_TYPES}: {@code describe} scans only the plugin jars it is given
     * (the three JDBC plugins), so a native class no scanned jar holds needs no entry -- the
     * {@code io.kestra.plugin.core.storage} classes, for one, measured with {@code describe} on
     * 2026-10-03 (W9a Task 11). A native type whose class a scanned jar does ship must be added
     * here. No test checks this list against the Rust table; an earlier version of this comment
     * said one did, and none exists.
     */
    static final Set<String> NATIVE_TYPES = Set.of(
        "io.kestra.plugin.scripts.shell.Commands",
        "io.kestra.plugin.scripts.shell.Script",
        "io.kestra.plugin.scripts.python.Commands",
        "io.kestra.plugin.scripts.python.Script",
        "io.kestra.plugin.core.log.Log",
        "io.kestra.plugin.core.debug.Return",
        "io.kestra.plugin.core.execution.Fail",
        "io.kestra.plugin.core.flow.Sleep"
    );

    /**
     * Task classes kept out of the catalog because they cannot run without something egret does not
     * provide, with the reason. <b>Empty since W9a</b>: W5b excluded {@code postgresql.Batch},
     * {@code mysql.Batch}, {@code postgresql.CopyIn} and {@code postgresql.CopyOut} for needing internal
     * storage; {@link EgretStorage} provides it, and W9a Task 1 ran each one's storage part on the
     * artifact ({@code oracle-exec/w9a-storage.json}, {@code plugin_storage.still_refused_values} is {}).
     */
    static final Map<String, String> NEEDS_STORAGE = Map.of();

    private EgretPluginHost() {
    }

    public static void main(String[] args) {
        if (args.length == 2 && args[0].equals("run")) {
            MaskingOutputStream stdout = new MaskingOutputStream(new FileOutputStream(FileDescriptor.out));
            MaskingOutputStream stderr = new MaskingOutputStream(new FileOutputStream(FileDescriptor.err));
            System.setOut(maskingPrintStream(stdout));
            System.setErr(maskingPrintStream(stderr));
            PrintStream outputs = maskingPrintStream(stdout.unmasked());
            int code = execute(Path.of(args[1]), System.out, outputs, killWaitMs());
            finish(stdout);
            finish(stderr);
            System.exit(code);
        } else if (args.length == 2 && args[0].equals("describe")) {
            try {
                Map<String, Object> catalog = describe(Path.of(args[1]));
                System.out.println(catalogMapper().writeValueAsString(catalog));
                System.out.flush();
                System.exit(EXIT_OK);
            } catch (Exception e) {
                System.err.println("describe failed: " + e);
                e.printStackTrace(System.err);
                System.exit(1);
            }
        } else if (args.length == 2 && args[0].equals("evaluate-trigger")) {
            MaskingOutputStream stdout = new MaskingOutputStream(new FileOutputStream(FileDescriptor.out));
            MaskingOutputStream stderr = new MaskingOutputStream(new FileOutputStream(FileDescriptor.err));
            System.setOut(maskingPrintStream(stdout));
            System.setErr(maskingPrintStream(stderr));
            PrintStream outputs = maskingPrintStream(stdout.unmasked());
            int code = evaluateTrigger(Path.of(args[1]), System.out, outputs);
            finish(stdout);
            finish(stderr);
            System.exit(code);
        } else {
            System.err.println("usage: EgretPluginHost run <task.json> | evaluate-trigger <task.json> | describe <plugins-dir>");
            System.exit(EXIT_REFUSED);
        }
    }

    /** A UTF-8 autoflushing {@code PrintStream} over {@code sink} (a {@link MaskingOutputStream}, or its unmasked side). */
    static PrintStream maskingPrintStream(OutputStream sink) {
        return new PrintStream(sink, true, StandardCharsets.UTF_8);
    }

    private static void finish(MaskingOutputStream stream) {
        try {
            stream.finish();
        } catch (IOException e) {
            // Nothing is left to report it on.
        }
    }

    private static long killWaitMs() {
        String v = System.getenv("EGRET_KILL_WAIT_MS");
        if (v == null || v.isBlank()) {
            return DEFAULT_KILL_WAIT_MS;
        }
        try {
            return Long.parseLong(v.trim());
        } catch (NumberFormatException e) {
            HOST_LOG.warn("EGRET_KILL_WAIT_MS={} is not a number; using {} ms", v, DEFAULT_KILL_WAIT_MS);
            return DEFAULT_KILL_WAIT_MS;
        }
    }

    // --- run ---------------------------------------------------------------------------

    /** Test seam: runs {@code task.json} with no shutdown hook and never calls {@code System.exit}. */
    static int execute(Path taskJson, PrintStream out) {
        return execute(taskJson, out, out, null);
    }

    /** {@code outputs} carries the success marker only; everything else goes to {@code out}. */
    private static int execute(Path taskJson, PrintStream out, PrintStream outputs, Long killWaitMs) {
        Loaded loaded;
        try {
            loaded = loadAll(taskJson);
        } catch (Refused e) {
            return fail(out, EXIT_REFUSED, e.getMessage(), null);
        }
        Task task = loaded.task();

        // The plugin's temp files go to $WORKING_DIR/.egret/tmp, which egret creates world-writable
        // (W9a Task 9, measured live: `docker cp` makes $WORKING_DIR itself root-owned and the image
        // runs as USER 65532, so Kestra's LocalWorkingDir could not create its directory there and
        // every STORE failed with NoSuchFileException on its temp file). Under $WORKING_DIR, scratch
        // stays bounded by the working directory's emptyDir sizeLimit on Kubernetes (fix round 1).
        String base = System.getenv("WORKING_DIR");
        Path workingDirBase = base == null || base.isBlank()
            ? Path.of(System.getProperty("java.io.tmpdir"))
            : Path.of(base);
        Path scratch = scratchUnder(workingDirBase);
        ShimRunContext runContext = new ShimRunContext(scratch, workingDirBase, task, loaded.storage());
        runContext.withVariables(loaded.variables());

        try {
            runContext.validate(task);
        } catch (ConstraintViolationException e) {
            return fail(out, EXIT_REFUSED, "invalid " + task.getType() + ": " + e.getMessage(), null);
        }

        KillSwitch killSwitch = null;
        if (killWaitMs != null) {
            RunnableTask<?> lifecycle = (RunnableTask<?>) task;
            KillSwitch ks = new KillSwitch(lifecycle::kill, killWaitMs);
            Runtime.getRuntime().addShutdownHook(new Thread(() -> ks.onTerm(System.out), "egret-shutdown"));
            killSwitch = ks;
        }

        Output output;
        try {
            output = ((RunnableTask<?>) task).run(runContext);
        } catch (Throwable t) {
            int code = exitCodeFor(t);
            return fail(out, code, failureMessage(t), t);
        } finally {
            if (killSwitch != null) {
                killSwitch.runReturned();
            }
            runContext.cleanup();
        }

        Map<String, Object> result = output == null ? Map.of() : JacksonMapper.toMap(output);
        try {
            outputs.println(outputsLine(result));
            if (!runContext.kvMutations().isEmpty()) {
                outputs.println(kvLine(runContext.kvMutations()));
            }
            outputs.flush();
        } catch (IOException e) {
            return fail(out, EXIT_PLUGIN_THREW, "the outputs could not be serialized: " + e.getMessage(), e);
        }
        return EXIT_OK;
    }

    // --- evaluate-trigger (#18d-1) -------------------------------------------------------

    /**
     * Evaluates a Kestra <b>polling</b> plugin trigger once. {@code task.json} carries {@code type},
     * pre-rendered {@code properties}, the {@code variables} snapshot, {@code triggerContext}
     * ({triggerId, namespace, flowId, date, nextExecutionDate, backfill, stopAfter}) and {@code flow}
     * ({namespace, id}). Prints {@code ::{"trigger":{"fired":false}}::} or
     * {@code ::{"trigger":{"fired":true,"outputs":{..},"labels":[..]}}::} on {@code outputs}, unmasked
     * like the outputs line (masking corrupts the marker).
     */
    static int evaluateTrigger(Path taskJson, PrintStream out, PrintStream outputs) {
        Map<String, Object> doc;
        AbstractTrigger trigger;
        try {
            doc = MAPPER.readValue(Files.readAllBytes(taskJson), MAP);
        } catch (IOException e) {
            return fail(out, EXIT_REFUSED, "cannot read " + taskJson + ": " + e.getMessage(), null);
        }
        try {
            trigger = loadTrigger(doc);
        } catch (Refused e) {
            return fail(out, EXIT_REFUSED, e.getMessage(), null);
        }
        return evaluateTrigger(trigger, doc, out, outputs);
    }

    /**
     * Loads the trigger past the catalog gate: {@link #loadAll} admits only a {@link RunnableTask}, and a
     * {@code *.Trigger} sits in the catalog's {@code excluded}. The plugin registry resolves the class.
     */
    static AbstractTrigger loadTrigger(Map<String, Object> doc) throws Refused {
        if (doc.get("mask") instanceof List<?> mask) {
            Masker.set(mask.stream().filter(String.class::isInstance).map(String.class::cast).toList());
        }
        if (!(doc.get("type") instanceof String type) || type.isBlank()) {
            throw new Refused("task.json has no \"type\"");
        }
        if (!(doc.getOrDefault("properties", Map.of()) instanceof Map<?, ?> properties)) {
            throw new Refused("task.json \"properties\" is not an object");
        }
        Map<String, Object> spec = new LinkedHashMap<>();
        properties.forEach((k, v) -> spec.put(String.valueOf(k), v));
        spec.put("id", doc.get("triggerContext") instanceof Map<?, ?> tc && tc.get("triggerId") instanceof String s
            ? s : "egret");
        spec.put("type", type);
        AbstractTrigger trigger;
        try {
            trigger = MAPPER.convertValue(spec, AbstractTrigger.class);
        } catch (IllegalArgumentException e) {
            throw new Refused("invalid " + type + ": " + e.getMessage());
        }
        if (trigger == null || !trigger.getClass().getName().equals(type)) {
            throw new Refused("type " + type + " deserialized to "
                + (trigger == null ? "null" : trigger.getClass().getName()));
        }
        return trigger;
    }

    /** Test seam: the evaluation itself, over an already-loaded trigger. */
    static int evaluateTrigger(AbstractTrigger trigger, Map<String, Object> doc, PrintStream out,
                               PrintStream outputs) {
        if (!(trigger instanceof PollingTriggerInterface polling)) {
            return fail(out, EXIT_REFUSED,
                "realtime plugin triggers are not supported; polling only (" + trigger.getClass().getName() + ")", null);
        }
        ShimRunContext.StorageSpec storage;
        Map<String, Object> variables;
        TriggerContext triggerContext;
        Flow flow;
        try {
            storage = storageSpec(doc);
            variables = variables(doc);
            triggerContext = triggerContext(doc);
            flow = flow(doc, triggerContext);
        } catch (Refused e) {
            return fail(out, EXIT_REFUSED, e.getMessage(), null);
        }

        String base = System.getenv("WORKING_DIR");
        Path workingDirBase = base == null || base.isBlank()
            ? Path.of(System.getProperty("java.io.tmpdir"))
            : Path.of(base);
        ShimRunContext runContext = new ShimRunContext(scratchUnder(workingDirBase), workingDirBase, storage);
        runContext.withVariables(variables);
        runContext.forTrigger(IdUtils.create());

        Optional<TriggerEvaluationResult> result;
        try {
            ConditionContext conditionContext = ConditionContext.builder()
                .flow(flow)
                .execution(null)
                .runContext(runContext)
                .variables(variables)
                .build();
            // eval(), not the deprecated evaluate(): its interface default throws "Implement eval() instead".
            result = polling.eval(conditionContext, triggerContext);
        } catch (Throwable t) {
            return fail(out, exitCodeFor(t), failureMessage(t), t);
        } finally {
            runContext.cleanup();
        }

        try {
            outputs.println(triggerLine(result.orElse(null)));
            outputs.flush();
        } catch (IOException e) {
            return fail(out, EXIT_PLUGIN_THREW, "the trigger marker could not be serialized: " + e.getMessage(), e);
        }
        return EXIT_OK;
    }

    /** The trigger marker: unmasked, like {@link #outputsLine}. {@code null} means the poll did not fire. */
    static String triggerLine(TriggerEvaluationResult fired) throws IOException {
        Map<String, Object> trigger = new LinkedHashMap<>();
        if (fired == null) {
            trigger.put("fired", false);
        } else {
            trigger.put("fired", true);
            Map<String, Object> variables = fired.trigger() == null ? null : fired.trigger().getVariables();
            trigger.put("outputs", variables == null ? Map.of() : variables);
            List<Map<String, String>> labels = new ArrayList<>();
            if (fired.labels() != null) {
                for (io.kestra.core.models.Label l : fired.labels()) {
                    labels.add(Map.of("key", l.key(), "value", l.value()));
                }
            }
            trigger.put("labels", labels);
        }
        return "::" + MAPPER.writeValueAsString(Map.of("trigger", trigger)) + "::";
    }

    private static TriggerContext triggerContext(Map<String, Object> doc) throws Refused {
        if (!(doc.get("triggerContext") instanceof Map<?, ?> tc)) {
            throw new Refused("task.json has no \"triggerContext\" object");
        }
        try {
            return TriggerContext.builder()
                .triggerId((String) tc.get("triggerId"))
                .namespace((String) tc.get("namespace"))
                .flowId((String) tc.get("flowId"))
                .date(zoned(tc.get("date"), ZonedDateTime.now()))
                .nextExecutionDate(zoned(tc.get("nextExecutionDate"), null))
                .backfill(tc.get("backfill") == null ? null : MAPPER.convertValue(tc.get("backfill"), Backfill.class))
                .stopAfter(tc.get("stopAfter") == null ? null
                    : MAPPER.convertValue(tc.get("stopAfter"), new TypeReference<List<State.Type>>() {}))
                .build();
        } catch (ClassCastException | IllegalArgumentException | java.time.format.DateTimeParseException e) {
            throw new Refused("task.json \"triggerContext\" is invalid: " + e.getMessage());
        }
    }

    private static ZonedDateTime zoned(Object v, ZonedDateTime fallback) {
        return v instanceof String s && !s.isBlank() ? ZonedDateTime.parse(s) : fallback;
    }

    private static Flow flow(Map<String, Object> doc, TriggerContext tc) throws Refused {
        String namespace = tc.getNamespace();
        String id = tc.getFlowId();
        if (doc.get("flow") instanceof Map<?, ?> f) {
            namespace = f.get("namespace") instanceof String s ? s : namespace;
            id = f.get("id") instanceof String s ? s : id;
        }
        if (namespace == null || id == null) {
            throw new Refused("task.json has no flow namespace/id");
        }
        return Flow.builder().id(id).namespace(namespace).build();
    }

    /**
     * The success marker, <b>the one line the host does not mask</b> (W5b fix round 1, I1): outputs are
     * not masked, as in Kestra (spec §6, §12). Masking them was measured to corrupt real results: the
     * live test's username secret {@code w5b} turned the returned {@code 'w5b-t6'} into
     * {@code '******-t6'}. A value reaches this line only when the task returns it -- a query that
     * selects a secret -- and egret stores the same outputs on the task run.
     */
    static String outputsLine(Map<String, Object> outputs) throws IOException {
        return "::" + MAPPER.writeValueAsString(Map.of("outputs", outputs)) + "::";
    }

    /**
     * The KV marker (#18a): the writes the plugin made through {@code namespaceKv()}, in order, printed
     * only after a clean run. egret applies them on exit 0 and drops them otherwise. Unmasked, like outputs.
     */
    static String kvLine(List<EgretKVStore.Mutation> mutations) throws IOException {
        List<Map<String, Object>> ops = new ArrayList<>();
        for (EgretKVStore.Mutation m : mutations) {
            Map<String, Object> op = new LinkedHashMap<>();
            op.put("op", m.op());
            op.put("namespace", m.namespace());
            op.put("key", m.key());
            if ("put".equals(m.op())) {
                op.put("value", m.value());
                // Only the conditional put says so: egret reads an absent flag as an overwrite.
                if (!m.overwrite()) {
                    op.put("overwrite", false);
                }
                if (m.description() != null) {
                    op.put("description", m.description());
                }
                if (m.expiration() != null) {
                    op.put("expiration", m.expiration().toString());
                }
            }
            ops.add(op);
        }
        return "::" + MAPPER.writeValueAsString(Map.of("kv", ops)) + "::";
    }

    /**
     * {@code <workingDir>/.egret/tmp} when it exists or can be made; else the JVM's temp directory (a
     * host run by hand, without egret's runner), with a WARN line.
     */
    static Path scratchUnder(Path workingDirBase) {
        Path scratch = workingDirBase.resolve(EgretStorage.TMP_DIR);
        try {
            Files.createDirectories(scratch);
            if (Files.isWritable(scratch)) {
                return scratch;
            }
        } catch (IOException e) {
            // fall through
        }
        Path tmp = Path.of(System.getProperty("java.io.tmpdir"));
        HOST_LOG.warn("{} is not writable; the plugin's temp files go to {}", scratch, tmp);
        return tmp;
    }

    static final class Refused extends Exception {
        Refused(String message) {
            super(message);
        }
    }

    /** A task and what {@code task.json} says about its storage. */
    record Loaded(Task task, ShimRunContext.StorageSpec storage, Map<String, Object> variables) {
    }

    static Task load(Path taskJson) throws Refused {
        return loadAll(taskJson).task();
    }

    static Loaded loadAll(Path taskJson) throws Refused {
        Map<String, Object> doc;
        try {
            doc = MAPPER.readValue(Files.readAllBytes(taskJson), MAP);
        } catch (IOException e) {
            throw new Refused("cannot read " + taskJson + ": " + e.getMessage());
        }
        // First, before anything below can log a property: the values to mask.
        if (doc.get("mask") instanceof List<?> mask) {
            Masker.set(mask.stream().filter(String.class::isInstance).map(String.class::cast).toList());
        }
        if (!(doc.get("type") instanceof String type) || type.isBlank()) {
            throw new Refused("task.json has no \"type\"");
        }
        Object props = doc.getOrDefault("properties", Map.of());
        if (!(props instanceof Map<?, ?> properties)) {
            throw new Refused("task.json \"properties\" is not an object");
        }

        Map<?, ?> catalog = catalogClasses();
        if (!(catalog.get(type) instanceof Map<?, ?> cls)) {
            throw new Refused("type " + type + " is not in the plugin host's catalog");
        }

        Map<String, Object> spec = new LinkedHashMap<>();
        properties.forEach((k, v) -> spec.put(String.valueOf(k), v));
        spec.put("id", "egret");
        spec.put("type", type);
        // W5b Task 6 fix 1: every JDBC task runs WITHOUT a connection pool, whatever the author
        // wrote. The plugin defaults to a Hikari pool that registers its own JVM shutdown hook
        // (`kestra-jdbc-pool-shutdown`), which on SIGTERM aborts the connection -- closing the
        // socket and sending no cancel -- concurrently with our KillSwitch's kill(). When it wins,
        // pgjdbc's cancelQuery() sees a closed connection and never sends the cancel, and the query
        // outlives its timed-out task. A one-shot JVM gains nothing from a pool, so an author's
        // `connectionPooling: true` is overridden rather than refused: it changes performance only,
        // never what the task does.
        if (cls.get("properties") instanceof Map<?, ?> schema && schema.containsKey(CONNECTION_POOLING)) {
            if (spec.containsKey(CONNECTION_POOLING)) {
                HOST_LOG.debug("{}: {} = {} overridden to false", type, CONNECTION_POOLING, spec.get(CONNECTION_POOLING));
            }
            spec.put(CONNECTION_POOLING, false);
        }

        Task task;
        try {
            // PluginDeserializer falls back to DefaultPluginRegistry.getOrCreate() with no
            // KestraContext (spike trap 1): no Micronaut.
            task = MAPPER.convertValue(spec, Task.class);
        } catch (IllegalArgumentException e) {
            throw new Refused("invalid " + type + ": " + e.getMessage());
        }
        if (task == null || !task.getClass().getName().equals(type)) {
            throw new Refused("type " + type + " deserialized to " + (task == null ? "null" : task.getClass().getName()));
        }
        if (!(task instanceof RunnableTask<?>)) {
            throw new Refused("type " + type + " is not a runnable task");
        }
        return new Loaded(task, storageSpec(doc), variables(doc));
    }

    /** {@code task.json}'s storage keys (W9a spec §5); each one absent means "none". */
    static ShimRunContext.StorageSpec storageSpec(Map<String, Object> doc) throws Refused {
        Map<String, String> staged = new LinkedHashMap<>();
        if (doc.get("storage") instanceof Map<?, ?> m) {
            for (Map.Entry<?, ?> e : m.entrySet()) {
                if (!(e.getKey() instanceof String uri) || !(e.getValue() instanceof String rel)) {
                    throw new Refused("task.json \"storage\" maps a URI to a path, both strings");
                }
                staged.put(uri, rel);
            }
        } else if (doc.get("storage") != null) {
            throw new Refused("task.json \"storage\" is not an object");
        }
        URI baseUri = null;
        if (doc.get("baseUri") instanceof String b) {
            try {
                baseUri = new URI(b);
            } catch (URISyntaxException e) {
                throw new Refused("task.json \"baseUri\" is not a URI: " + e.getMessage());
            }
        }
        long maxTaskBytes = doc.get("maxTaskBytes") instanceof Number n ? n.longValue() : 0;
        Map<String, String> context = null;
        if (doc.get("context") instanceof Map<?, ?> c) {
            context = new LinkedHashMap<>();
            for (String k : List.of("namespace", "flowId", "executionId", "taskId", "taskRunId")) {
                if (!(c.get(k) instanceof String v)) {
                    throw new Refused("task.json \"context\" has no string \"" + k + "\"");
                }
                context.put(k, v);
            }
        }
        return new ShimRunContext.StorageSpec(staged, baseUri, maxTaskBytes, context, namespaceFiles(doc),
            stagedKv(doc));
    }

    /** {@code task.json}'s optional {@code variables}: the snapshot Kestra's renderer evaluates over. */
    @SuppressWarnings("unchecked")
    static Map<String, Object> variables(Map<String, Object> doc) throws Refused {
        Object v = doc.get("variables");
        if (v == null) {
            return Map.of();
        }
        if (!(v instanceof Map<?, ?>)) {
            throw new Refused("task.json \"variables\" is not an object");
        }
        return (Map<String, Object>) v;
    }

    /** {@code task.json}'s {@code kv} (#18a): entries egret staged for the flow's namespace and children. */
    static List<EgretKVStore.Staged> stagedKv(Map<String, Object> doc) throws Refused {
        Object v = doc.get("kv");
        if (v == null) {
            return List.of();
        }
        if (!(v instanceof List<?> list)) {
            throw new Refused("task.json \"kv\" is not a list");
        }
        List<EgretKVStore.Staged> out = new ArrayList<>();
        for (Object o : list) {
            if (!(o instanceof Map<?, ?> m)
                || !(m.get("namespace") instanceof String namespace)
                || !(m.get("key") instanceof String key)
                || !(m.get("description") == null || m.get("description") instanceof String)
                || !(m.get("expiration") == null || m.get("expiration") instanceof String)) {
                throw new Refused("task.json \"kv\" holds an entry that is not {\"namespace\", \"key\": "
                    + "strings, \"value\", \"description\": string or null, \"expiration\": ISO-8601 string or null}");
            }
            java.time.Instant expiration = null;
            if (m.get("expiration") instanceof String e) {
                try {
                    expiration = java.time.Instant.parse(e);
                } catch (java.time.format.DateTimeParseException ex) {
                    throw new Refused("task.json \"kv\" entry \"" + key + "\" has a bad expiration: "
                        + ex.getMessage());
                }
            }
            out.add(new EgretKVStore.Staged(namespace, key, m.get("value"), (String) m.get("description"),
                expiration));
        }
        return List.copyOf(out);
    }

    /** {@code task.json}'s {@code namespaceFiles} (W9b spec §10); absent means none. */
    static List<EgretNamespace.Staged> namespaceFiles(Map<String, Object> doc) throws Refused {
        Object v = doc.get("namespaceFiles");
        if (v == null) {
            return List.of();
        }
        if (!(v instanceof List<?> list)) {
            throw new Refused("task.json \"namespaceFiles\" is not a list");
        }
        List<EgretNamespace.Staged> out = new ArrayList<>();
        for (Object o : list) {
            if (!(o instanceof Map<?, ?> m)
                || !(m.get("uri") instanceof String uri)
                || !(m.get("namespace") instanceof String namespace)
                || !(m.get("path") instanceof String path)
                || !(m.get("revision") instanceof Number revision)
                || !(m.get("size") instanceof Number size)
                || !(m.get("staged") instanceof String staged)) {
                throw new Refused("task.json \"namespaceFiles\" holds an entry that is not {\"uri\", "
                    + "\"namespace\", \"path\", \"staged\": strings, \"revision\", \"size\": numbers}");
            }
            out.add(new EgretNamespace.Staged(uri, namespace, path, revision.intValue(), size.longValue(), staged));
        }
        return List.copyOf(out);
    }

    /** The catalog's {@code classes} map: FQCN -> {properties, outputs}. */
    private static Map<?, ?> catalogClasses() throws Refused {
        try (InputStream in = EgretPluginHost.class.getClassLoader().getResourceAsStream("catalog.json")) {
            if (in == null) {
                throw new Refused("the plugin host has no catalog.json on its classpath");
            }
            Map<String, Object> catalog = MAPPER.readValue(in, MAP);
            if (!(catalog.get("classes") instanceof Map<?, ?> m)) {
                throw new Refused("the plugin host's catalog.json has no \"classes\"");
            }
            return m;
        } catch (IOException e) {
            throw new Refused("the plugin host's catalog.json cannot be read: " + e.getMessage());
        }
    }

    /**
     * 4 when anything in the cause chain is {@link EgretUnsupported}, 5 for an invalid KV key,
     * 6 for {@code secret()} in a host render, 2 for a constraint violation, else 3.
     */
    static int exitCodeFor(Throwable t) {
        for (Throwable c = t; c != null; c = c.getCause() == c ? null : c.getCause()) {
            if (c instanceof EgretUnsupported) {
                return EXIT_NEEDS_W9;
            }
            if (c instanceof EgretInvalidKvKey) {
                return EXIT_INVALID_KV_KEY;
            }
            if (c instanceof EgretSecretRefused) {
                return EXIT_SECRET_IN_RENDER;
            }
        }
        if (t instanceof ConstraintViolationException) {
            return EXIT_REFUSED;
        }
        return EXIT_PLUGIN_THREW;
    }

    static String failureMessage(Throwable t) {
        for (Throwable c = t; c != null; c = c.getCause() == c ? null : c.getCause()) {
            if (c instanceof EgretUnsupported || c instanceof EgretInvalidKvKey
                || c instanceof EgretSecretRefused) {
                return c.getMessage();
            }
        }
        StringBuilder sb = new StringBuilder(t.getClass().getName()).append(": ").append(t.getMessage());
        int depth = 0;
        for (Throwable c = t.getCause(); c != null && c != c.getCause() && depth < 3; c = c.getCause(), depth++) {
            sb.append(" (caused by ").append(c.getClass().getName()).append(": ").append(c.getMessage()).append(')');
        }
        return sb.toString();
    }

    static int fail(PrintStream out, int code, String rawMessage, Throwable t) {
        // Masked before it is logged, truncated or JSON-encoded: an exception's text can echo a
        // connection string, and a value JSON escapes would not match on the encoded line.
        String message = Masker.mask(rawMessage);
        if (t != null) {
            HOST_LOG.error(message, t);
        } else {
            HOST_LOG.error(message);
        }
        Map<String, Object> failure = new LinkedHashMap<>();
        failure.put("code", code);
        failure.put("message", truncate(message));
        try {
            out.println("::" + MAPPER.writeValueAsString(Map.of("egretFailure", failure)) + "::");
        } catch (IOException e) {
            out.println("::{\"egretFailure\":{\"code\":" + code + ",\"message\":\"(unserializable)\"}}::");
        }
        out.flush();
        return code;
    }

    static String truncate(String message) {
        byte[] bytes = message.getBytes(StandardCharsets.UTF_8);
        if (bytes.length <= MAX_FAILURE_BYTES) {
            return message;
        }
        // Cut on a code-point boundary so the result stays valid UTF-8.
        int end = message.length();
        while (message.substring(0, end).getBytes(StandardCharsets.UTF_8).length > MAX_FAILURE_BYTES - 3) {
            end = message.offsetByCodePoints(end, -1);
        }
        return message.substring(0, end) + "…";
    }

    // --- describe ----------------------------------------------------------------------

    /**
     * The catalog egret embeds: every runnable task class in the locked jars, with its properties'
     * JSON schemas (Kestra's own {@link JsonSchemaGenerator}) and its output names. The jars must
     * also be on this JVM's classpath; {@code plugins-dir/plugins.lock} is the lockfile
     * {@code fetch-plugins.sh} checked them against.
     */
    static Map<String, Object> describe(Path pluginsDir) throws IOException {
        byte[] lock = Files.readAllBytes(pluginsDir.resolve("plugins.lock"));
        JsonSchemaGenerator generator = new JsonSchemaGenerator(DefaultPluginRegistry.getOrCreate());

        Map<String, Object> classes = new TreeMap<>();
        Map<String, String> excluded = new TreeMap<>();
        Map<String, String> reasons = new TreeMap<>();
        for (String line : new String(lock, StandardCharsets.UTF_8).split("\n")) {
            line = line.strip();
            if (line.isEmpty() || line.startsWith("#")) {
                continue;
            }
            String[] coord = line.split("\\s+")[0].split(":");
            String jarName = coord[1] + "-" + coord[2] + ".jar";
            for (String fqcn : servicesOf(pluginsDir.resolve(jarName))) {
                Class<?> cls;
                try {
                    cls = Class.forName(fqcn, false, EgretPluginHost.class.getClassLoader());
                } catch (ClassNotFoundException e) {
                    throw new IOException(fqcn + " (from " + jarName + ") is not on the classpath", e);
                }
                String source = cls.getProtectionDomain().getCodeSource().getLocation().getPath();
                if (!source.endsWith("/" + jarName)) {
                    throw new IOException(fqcn + " loaded from " + source + ", not from " + jarName);
                }

                String reason = exclusion(cls);
                if (reason != null) {
                    excluded.put(fqcn, exclusionCategory(cls));
                    reasons.put(fqcn, reason);
                    continue;
                }
                classes.put(fqcn, describeClass(generator, cls));
            }
        }
        reasons.forEach((fqcn, why) -> System.err.println("describe: excluded " + fqcn + ": " + why));

        Map<String, Object> catalog = new LinkedHashMap<>();
        catalog.put("lockSha256", sha256Hex(lock));
        catalog.put("kestra", KESTRA_VERSION);
        catalog.put("classes", classes);
        catalog.put("excluded", excluded);
        return catalog;
    }

    /**
     * Stable token for why {@code cls} is not admitted (null when it is). Order is load-bearing:
     * {@code AbstractBranch} is abstract AND flowable, so flowable must win over abstract.
     */
    static String exclusionCategory(Class<?> cls) {
        if (PollingTriggerInterface.class.isAssignableFrom(cls)) {
            return "trigger-polling";
        }
        if (RealtimeTriggerInterface.class.isAssignableFrom(cls)) {
            return "trigger-realtime";
        }
        if (AbstractTrigger.class.isAssignableFrom(cls)) {
            return "trigger";
        }
        if (FlowableTask.class.isAssignableFrom(cls) || ExecutableTask.class.isAssignableFrom(cls)) {
            return "flowable-or-dynamic";
        }
        if (!Task.class.isAssignableFrom(cls) || !RunnableTask.class.isAssignableFrom(cls)) {
            return "not-runnable";
        }
        if (java.lang.reflect.Modifier.isAbstract(cls.getModifiers())) {
            return "abstract";
        }
        if (NATIVE_TYPES.contains(cls.getName())) {
            return "native";
        }
        return NEEDS_STORAGE.containsKey(cls.getName()) ? "needs-storage" : null;
    }

    private static String exclusion(Class<?> cls) {
        if (AbstractTrigger.class.isAssignableFrom(cls)) {
            return "a trigger (polling plugin triggers are served by the scheduler; realtime triggers are not supported)";
        }
        if (!Task.class.isAssignableFrom(cls) || !RunnableTask.class.isAssignableFrom(cls)) {
            return "not a runnable task";
        }
        if (java.lang.reflect.Modifier.isAbstract(cls.getModifiers())) {
            return "abstract";
        }
        if (NATIVE_TYPES.contains(cls.getName())) {
            return "egret ports it natively (spec::registry::TASK_TYPES)";
        }
        return NEEDS_STORAGE.get(cls.getName());
    }

    @SuppressWarnings("unchecked")
    private static Map<String, Object> describeClass(JsonSchemaGenerator generator, Class<?> cls) {
        Map<String, Object> schema = generator.properties(null, (Class<Object>) cls);
        Map<String, Object> props = (Map<String, Object>) schema.getOrDefault("properties", Map.of());
        List<String> required = (List<String>) schema.getOrDefault("required", List.of());

        Map<String, Object> properties = new TreeMap<>();
        props.forEach((name, propSchema) -> {
            Map<String, Object> entry = new LinkedHashMap<>();
            entry.put("schema", stripDocs(propSchema));
            entry.put("required", required.contains(name));
            properties.put(name, entry);
        });

        Map<String, Object> outputSchema = generator.outputs(null, (Class<Object>) cls);
        List<String> outputs = new ArrayList<>(
            ((Map<String, Object>) outputSchema.getOrDefault("properties", Map.of())).keySet());
        outputs.sort(null);

        Map<String, Object> entry = new LinkedHashMap<>();
        entry.put("properties", properties);
        entry.put("outputs", outputs);
        return entry;
    }

    private static final Set<String> DOC_KEYS = Set.of("title", "description", "markdownDescription", "$examples");

    /** Drops documentation text from a schema; keeps every key that constrains a value. */
    @SuppressWarnings("unchecked")
    static Object stripDocs(Object node) {
        if (node instanceof Map<?, ?> map) {
            Map<String, Object> out = new TreeMap<>();
            ((Map<String, Object>) map).forEach((k, v) -> {
                if (DOC_KEYS.contains(k)) {
                    return;
                }
                if (k.equals("properties") && v instanceof Map<?, ?> props) {
                    Map<String, Object> kept = new TreeMap<>();
                    ((Map<String, Object>) props).forEach((name, s) -> kept.put(name, stripDocs(s)));
                    out.put(k, kept);
                } else {
                    out.put(k, stripDocs(v));
                }
            });
            return out;
        }
        if (node instanceof List<?> list) {
            return list.stream().map(EgretPluginHost::stripDocs).toList();
        }
        return node;
    }

    private static List<String> servicesOf(Path jar) throws IOException {
        try (ZipFile zip = new ZipFile(jar.toFile())) {
            ZipEntry entry = zip.getEntry("META-INF/services/io.kestra.core.models.Plugin");
            if (entry == null) {
                throw new IOException(jar + " declares no io.kestra.core.models.Plugin service");
            }
            try (InputStream in = zip.getInputStream(entry)) {
                return new String(in.readAllBytes(), StandardCharsets.UTF_8).lines()
                    .map(String::strip)
                    .filter(l -> !l.isEmpty() && !l.startsWith("#"))
                    .toList();
            }
        }
    }

    static String sha256Hex(byte[] bytes) {
        try {
            return HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(bytes));
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }

    static ObjectMapper catalogMapper() {
        return JacksonMapper.ofJson().copy()
            .enable(SerializationFeature.INDENT_OUTPUT)
            .enable(SerializationFeature.ORDER_MAP_ENTRIES_BY_KEYS);
    }
}
