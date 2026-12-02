package io.kestra.core.runners;

import java.io.IOException;
import java.net.URI;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.stream.Collectors;

import org.hibernate.validator.messageinterpolation.ParameterMessageInterpolator;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

import io.kestra.core.exceptions.IllegalVariableEvaluationException;
import io.kestra.core.models.Plugin;
import io.kestra.core.models.executions.AbstractMetricEntry;
import io.kestra.core.models.property.PropertyValueExtractor;
import io.kestra.core.models.tasks.Task;
import io.kestra.core.storages.InternalStorage;
import io.kestra.core.storages.Namespace;
import io.kestra.core.storages.NamespaceFactory;
import io.kestra.core.storages.Storage;
import io.kestra.core.storages.StorageContext;
import io.kestra.core.storages.StorageInterface;
import io.kestra.core.storages.kv.KVStore;
import jakarta.validation.ConstraintViolation;
import jakarta.validation.ConstraintViolationException;
import jakarta.validation.Validation;
import jakarta.validation.Validator;

/**
 * The {@link RunContext} one Kestra plugin task runs against, in egret's plugin host, with no
 * Micronaut context (programme spec §3, W5b spec §3).
 *
 * <p>It extends {@link DefaultRunContext}, not {@link RunContext}: {@code RunContextProperty}'s
 * constructor casts to {@code DefaultRunContext} to read the task (spike trap 2). It lives in
 * Kestra's own package because that constructor and {@code setTask} are package-private (trap 3).
 *
 * <ul>
 *   <li>Every {@code render*} is Kestra's own {@link VariableRenderer} over the variable snapshot
 *       {@code task.json} ships ({@link #getVariables()}), plus per-call extra variables (#18b). The
 *       snapshot is masked and the host has no secret source, so the {@code secret()} Pebble function is
 *       unsupported in a host render: it fails as a render error
 *       ({@code IllegalVariableEvaluationException}, exit 3), never leaking a value.</li>
 *   <li>{@link #logger()} writes {@code LEVEL message} lines to stdout (logback.xml).</li>
 *   <li>{@link #metric} logs one DEBUG line.</li>
 *   <li>{@link #workingDir()} is Kestra's own {@link LocalWorkingDir} under the JVM's temp directory
 *       (W9a Task 9: on Docker, {@code $WORKING_DIR} is root-owned and the host runs as USER 65532).</li>
 *   <li>{@link #storage()} is Kestra's own {@link InternalStorage} over {@link EgretStorage}: the files
 *       egret staged and the ones this task writes (W9a spec §9.1); its {@code namespace(ns)} is an
 *       {@link EgretNamespace}, read-only, over the namespace files egret staged (W9b spec §10,
 *       2026-10-06).</li>
 *   <li>KV, encryption, ACLs and the application context throw {@link EgretUnsupported} (the refused
 *       {@code RunContext} methods, exit 4; not to be confused with {@code secret()} inside a render, above).</li>
 * </ul>
 */
public class ShimRunContext extends DefaultRunContext {
    static final Logger TASK_LOG = LoggerFactory.getLogger("egret.task");

    private static final class ValidatorHolder {
        // Kestra's own validator, without its Micronaut factory: CustomValidatorFactoryProvider builds
        // Hibernate Validator with ParameterMessageInterpolator, no XML configuration and
        // PropertyValueExtractor (without it, a constraint on Property<T>'s T is a declaration error).
        static final Validator VALIDATOR = Validation.byDefaultProvider()
            .configure()
            .messageInterpolator(new ParameterMessageInterpolator())
            .ignoreXmlConfiguration()
            .addValueExtractor(new PropertyValueExtractor())
            .buildValidatorFactory()
            .getValidator();
    }

    /**
     * What {@code task.json} says about storage (W9a spec §5): the staged files, this task run's prefix,
     * its byte cap, and the five values Kestra's {@link StorageContext.Task} is built from.
     *
     * @param staged {@code kestra:// URI -> path relative to $WORKING_DIR}
     * @param baseUri this task run's prefix, {@code null} when egret has no internal storage
     * @param context {@code namespace, flowId, executionId, taskId, taskRunId}; {@code null} when absent
     * @param namespaceFiles {@code task.json}'s {@code namespaceFiles} (W9b spec §10): every namespace file
     *     egret staged because a property named it whole, of any namespace
     */
    record StorageSpec(Map<String, String> staged, URI baseUri, long maxTaskBytes, Map<String, String> context,
                       List<EgretNamespace.Staged> namespaceFiles, List<EgretKVStore.Staged> kv) {
        static final StorageSpec NONE = new StorageSpec(Map.of(), null, 0, null);

        /** No KV staged. */
        StorageSpec(Map<String, String> staged, URI baseUri, long maxTaskBytes, Map<String, String> context,
                    List<EgretNamespace.Staged> namespaceFiles) {
            this(staged, baseUri, maxTaskBytes, context, namespaceFiles, List.of());
        }

        /** W9a's shape: no namespace file staged. */
        StorageSpec(Map<String, String> staged, URI baseUri, long maxTaskBytes, Map<String, String> context) {
            this(staged, baseUri, maxTaskBytes, context, List.of());
        }

        /**
         * What {@link EgretStorage} reads by URI: W9a's {@code storage} map, plus every staged namespace
         * file, under
         * <ul>
         *   <li>its literal URI when that is a {@code kestra:///…/_files/…} one ({@code fileURI}'s) -- so a
         *       plugin's {@code storage().getFile(uri)} reads it, as {@code CopyIn}'s {@code from} does;</li>
         *   <li>(fix round 1, I1) its CANONICAL URI, {@code NamespaceFile.of(ns, path, revision).uri()},
         *       for every entry, {@code nsfile://} ones included: Kestra's own read of an {@code nsfile://}
         *       value ({@code URIFetcher.fetch}, {@code Data.from}) is
         *       {@code storage().getFile(namespace(ns).get(path).uri())}, and {@link EgretNamespace#get}
         *       answers that URI. It names exactly the staged revision, so R1 still holds.</li>
         * </ul>
         * {@code task.json}'s {@code storage} map itself is unchanged (the controller's ruling).
         */
        Map<String, String> readableByUri() {
            Map<String, String> all = new LinkedHashMap<>(staged);
            for (EgretNamespace.Staged s : namespaceFiles) {
                if (s.uri().startsWith(EgretStorage.SCHEME + "://")) {
                    all.putIfAbsent(s.uri(), s.staged());
                }
                all.putIfAbsent(EgretNamespace.canonicalUri(s), s.staged());
            }
            return all;
        }
    }

    private final Path workingDirBase;
    private final WorkingDir workingDir;
    private final StorageSpec storageSpec;
    private final List<AbstractMetricEntry<?>> metrics = new ArrayList<>();
    private final List<EgretKVStore.Mutation> kvMutations = new ArrayList<>();
    private final VariableRenderer renderer;
    private Storage storage;
    /** Set only by {@link #forTrigger}: a polling trigger's evaluation, which has no log file (#18d-1). */
    private boolean triggerMode;

    public ShimRunContext(Path workingDirBase) {
        this(workingDirBase, StorageSpec.NONE);
    }

    ShimRunContext(Path workingDirBase, StorageSpec storageSpec) {
        this(workingDirBase, workingDirBase, storageSpec);
    }

    /**
     * @param scratchBase where Kestra's {@link LocalWorkingDir} makes its random directory (the
     *     plugin's temp files)
     * @param workingDirBase {@code $WORKING_DIR}: where egret staged {@code .egret/storage/} and
     *     collects {@code .egret/out/}
     */
    ShimRunContext(Path scratchBase, Path workingDirBase, StorageSpec storageSpec) {
        this(scratchBase, workingDirBase, storageSpec, EgretVariableRenderer.shared());
    }

    ShimRunContext(Path scratchBase, Path workingDirBase, StorageSpec storageSpec, VariableRenderer renderer) {
        this.renderer = renderer;
        this.workingDirBase = workingDirBase;
        this.workingDir = new LocalWorkingDir(scratchBase);
        this.storageSpec = storageSpec;
        setVariables(Collections.emptyMap());
        setPluginConfiguration(Collections.emptyMap());
    }

    ShimRunContext(Path workingDirBase, Task task) {
        this(workingDirBase, workingDirBase, StorageSpec.NONE);
        setTask(task);
    }

    ShimRunContext(Path scratchBase, Path workingDirBase, Task task, StorageSpec storageSpec) {
        this(scratchBase, workingDirBase, storageSpec);
        setTask(task);
    }

    /**
     * Puts this context in trigger mode (#18d-1): {@code TriggerService.generateExecution} reads
     * {@code getTriggerExecutionId()} (throws when unset) and {@code logFileURI()} on every fired poll.
     * Only the evaluate-trigger path calls this; a task run is unchanged.
     */
    void forTrigger(String triggerExecutionId) {
        this.triggerMode = true;
        setTriggerExecutionId(triggerExecutionId);
    }

    // --- rendering: Kestra's own VariableRenderer over the variable snapshot ------------

    @Override
    public String render(String inline) throws IllegalVariableEvaluationException {
        return inline == null ? null : renderer.render(inline, getVariables());
    }

    @Override
    public Object renderTyped(String inline) throws IllegalVariableEvaluationException {
        return inline == null ? null : renderer.renderTyped(inline, getVariables());
    }

    @Override
    public String render(String inline, Map<String, Object> variables) throws IllegalVariableEvaluationException {
        return inline == null ? null : renderer.render(inline, merged(variables));
    }

    @Override
    public List<String> render(List<String> inline) throws IllegalVariableEvaluationException {
        return render(inline, Map.of());
    }

    @Override
    public List<String> render(List<String> inline, Map<String, Object> variables)
        throws IllegalVariableEvaluationException {
        if (inline == null) {
            return null;
        }
        Map<String, Object> vars = merged(variables);
        List<String> out = new ArrayList<>(inline.size());
        for (String s : inline) {
            out.add(renderer.render(s, vars));
        }
        return out;
    }

    @Override
    public Set<String> render(Set<String> inline) throws IllegalVariableEvaluationException {
        return render(inline, Map.of());
    }

    @Override
    public Set<String> render(Set<String> inline, Map<String, Object> variables)
        throws IllegalVariableEvaluationException {
        if (inline == null) {
            return null;
        }
        Map<String, Object> vars = merged(variables);
        Set<String> out = new LinkedHashSet<>();
        for (String s : inline) {
            out.add(renderer.render(s, vars));
        }
        return out;
    }

    @Override
    public Map<String, Object> render(Map<String, Object> inline) throws IllegalVariableEvaluationException {
        return renderer.render(inline, getVariables());
    }

    @Override
    public Map<String, Object> render(Map<String, Object> inline, Map<String, Object> variables)
        throws IllegalVariableEvaluationException {
        return renderer.render(inline, merged(variables));
    }

    @Override
    public Map<String, String> renderMap(Map<String, String> inline) throws IllegalVariableEvaluationException {
        return renderMap(inline, Map.of());
    }

    @Override
    public Map<String, String> renderMap(Map<String, String> inline, Map<String, Object> variables)
        throws IllegalVariableEvaluationException {
        if (inline == null) {
            return null;
        }
        Map<String, Object> vars = merged(variables);
        Map<String, String> out = new LinkedHashMap<>();
        for (Map.Entry<String, String> e : inline.entrySet()) {
            out.put(renderer.render(e.getKey(), vars), renderer.render(e.getValue(), vars));
        }
        return out;
    }

    /** The snapshot plus per-call extra variables; the extras win on a collision. */
    private Map<String, Object> merged(Map<String, Object> extra) {
        Map<String, Object> m = new HashMap<>(getVariables());
        if (extra != null) {
            m.putAll(extra);
        }
        return m;
    }

    /** A context over {@code variables} and {@code renderer}, with no storage; for tests. */
    static ShimRunContext forTest(Map<String, Object> variables, VariableRenderer renderer) {
        Path tmp = Path.of(System.getProperty("java.io.tmpdir"));
        ShimRunContext ctx = new ShimRunContext(tmp, tmp, StorageSpec.NONE, renderer);
        ctx.setVariables(variables);
        return ctx;
    }

    /** Sets the variable snapshot {@code task.json} shipped. */
    void withVariables(Map<String, Object> variables) {
        setVariables(variables);
    }

    // --- what the shim provides ---------------------------------------------------------

    @Override
    public <T> void validate(T bean) {
        Set<ConstraintViolation<T>> violations = ValidatorHolder.VALIDATOR.validate(bean);
        if (!violations.isEmpty()) {
            throw new ConstraintViolationException(describe(violations), violations);
        }
    }

    static String describe(Set<? extends ConstraintViolation<?>> violations) {
        return violations.stream()
            .map(v -> v.getPropertyPath() + ": " + v.getMessage())
            .sorted()
            .collect(Collectors.joining("; "));
    }

    @Override
    public Logger logger() {
        return TASK_LOG;
    }

    @Override
    public List<AbstractMetricEntry<?>> metrics() {
        return metrics;
    }

    @Override
    public <T> RunContext metric(AbstractMetricEntry<T> metricEntry) {
        metrics.add(metricEntry);
        TASK_LOG.debug("metric {} {} = {}", metricEntry.getType(), metricEntry.getName(), metricEntry.getValue());
        return this;
    }

    @Override
    public WorkingDir workingDir() {
        return workingDir;
    }

    @Override
    public void cleanup() {
        try {
            workingDir.cleanup();
        } catch (IOException e) {
            TASK_LOG.warn("Unable to clean up the working directory: {}", e.getMessage());
        }
    }

    /**
     * A no-op: assets are Kestra lineage metadata (an Enterprise feature). {@code AbstractJdbcBaseQuery}
     * emits one for every {@code CREATE TABLE}, so throwing here would fail a plain DDL statement.
     */
    @Override
    public AssetEmitter assets() {
        return new AssetEmitter() {
            private final List<AssetEmit> emitted = new ArrayList<>();

            @Override
            public void emit(AssetEmit assetEmit) {
                emitted.add(assetEmit);
                TASK_LOG.debug("asset not recorded (egret keeps no Kestra assets): {}", assetEmit);
            }

            @Override
            public List<AssetEmit> emitted() {
                return emitted;
            }
        };
    }

    /**
     * Kestra's own {@link InternalStorage} over {@link EgretStorage} (W9a spec §9.1), built once, on
     * {@code task.json}'s storage context.
     *
     * <p>The third argument, the {@link NamespaceFactory}, is read by {@code InternalStorage} only in
     * {@code namespace()} (its constructor stores it; {@code getFile}/{@code putFile} never reach it --
     * read in 2.0.0-rc13's bytecode). It is {@link #namespaceFactory}'s, over the staged namespace files.
     */
    @Override
    public synchronized Storage storage() {
        if (storage == null) {
            Map<String, String> c = storageSpec.context();
            if (c == null) {
                // egret sends `context` with every task run of a flow's execution (fix round 1, I1); a
                // task.json without one is not such a run, and has no storage to read or write.
                throw new EgretUnsupported("storage() needs task.json's `context` (namespace, flow, "
                    + "execution, task, task run), which egret sends for a task run of a flow's execution; "
                    + "this task.json has none, so this run has no internal storage");
            }
            StorageContext context = StorageContext.forTask(null, c.get("namespace"), c.get("flowId"),
                c.get("executionId"), c.get("taskId"), c.get("taskRunId"), null);
            EgretStorage bridge = new EgretStorage(workingDirBase, storageSpec.readableByUri(), storageSpec.baseUri(),
                storageSpec.maxTaskBytes());
            storage = new InternalStorage(context, bridge, namespaceFactory(workingDirBase, storageSpec.namespaceFiles()));
        }
        return storage;
    }

    /**
     * W9b spec §10 (2026-10-06, replacing W9a's {@code NO_NAMESPACE_FILES}, which threw for every
     * namespace): {@code storage().namespace(ns)} is an {@link EgretNamespace} over the staged entries of
     * {@code ns} -- an empty one for a namespace no property named, never an exit 4. Kestra's
     * {@code InternalStorage.namespace(..)} calls {@code of(logger, tenant, ns, storage)} (read in
     * 2.0.0-rc13's bytecode); the {@code StorageInterface} it passes is not used: egret staged the bytes.
     */
    static NamespaceFactory namespaceFactory(Path workingDir, List<EgretNamespace.Staged> staged) {
        return new NamespaceFactory(null) {
            @Override
            public Namespace of(String tenantId, String namespace, StorageInterface storageInterface) {
                List<EgretNamespace.Staged> own = staged.stream().filter(s -> s.namespace().equals(namespace)).toList();
                return new EgretNamespace(tenantId, namespace, workingDir, own);
            }

            @Override
            public Namespace of(Logger logger, String tenantId, String namespace, StorageInterface storageInterface) {
                return of(tenantId, namespace, storageInterface);
            }
        };
    }

    // --- what egret does not provide ----------------------------------------------------

    @Override
    public URI logFileURI() {
        if (triggerMode) {
            // ExecutionTrigger.of(.., null) is legal; the trigger marker never carries a log file.
            return null;
        }
        throw new EgretUnsupported("logFileURI(): egret keeps a task's log lines in its log store, not as a file in "
            + "internal storage; read them from the execution's logs (plugin host §3.2)");
    }

    @Override
    public KVStore namespaceKv(String namespace) {
        // #18a: reads are served from the KV egret staged into task.json's "kv" (own namespace and children).
        Map<String, String> c = storageSpec.context();
        return new EgretKVStore(namespace, c == null ? null : c.get("namespace"), storageSpec.kv(), kvMutations);
    }

    /** Mutations the plugin recorded through {@link #namespaceKv}; read by the host after run(). */
    List<EgretKVStore.Mutation> kvMutations() {
        return kvMutations;
    }

    /**
     * Unsupported still: no class the catalog re-admits calls it (the bytecode of the three locked jars
     * references {@code inputAndOutput} nowhere; W9a Task 9).
     */
    @Override
    public InputAndOutput inputAndOutput() {
        throw new EgretUnsupported("inputAndOutput(): no plugin egret's catalog admits calls it; use the task's own "
            + "inputs and outputs (plugin host §3.2)");
    }

    @Override
    public LocalPath localPath() {
        throw new EgretUnsupported("localPath() reads files outside the working directory; use the task's working directory or storage() (plugin host §3.1)");
    }

    @Override
    public String decrypt(String encrypted) {
        throw new EgretUnsupported("decrypt(): egret's host holds no author secret key; use egret secrets (plugin host §3.1)");
    }

    @Override
    public String encrypt(String plaintext) {
        throw new EgretUnsupported("encrypt(): egret's host holds no author secret key; use egret secrets (plugin host §3.1)");
    }

    @Override
    public AclChecker acl() {
        throw new EgretUnsupported("acl(): egret has no Kestra namespace ACLs; access is governed by egret's own permissions (plugin host §3.1)");
    }

    @Override
    public SDK sdk() {
        throw new EgretUnsupported("sdk(): needs a Kestra server, which egret's host does not run (plugin host §3.2)");
    }

    @Override
    public RunContext cloneForPlugin(Plugin plugin) {
        throw new EgretUnsupported("cloneForPlugin(): nested task runners are egret's native flowables; use a flow task instead (plugin host §3.2)");
    }

    @Override
    public Services services() {
        throw new EgretUnsupported("services(): needs a Kestra application context, which egret's host does not run (plugin host §3.2)");
    }

    @Override
    public <T> java.util.Optional<T> getTaskProperty(String name, Class<T> clazz) {
        throw new EgretUnsupported("getTaskProperty(): needs a Kestra application context, which egret's host does not run (plugin host §3.2)");
    }
}
