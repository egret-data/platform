package io.kestra.core.runners;

import java.lang.reflect.Field;
import java.lang.reflect.Proxy;
import java.util.List;

import io.kestra.core.runners.configuration.VariableConfiguration;
import io.kestra.core.runners.pebble.Extension;
import io.kestra.core.runners.pebble.PebbleEngineFactory;
import io.kestra.core.runners.pebble.functions.RenderFunction;
import io.kestra.core.runners.pebble.functions.RenderOnceFunction;
import io.micronaut.context.ApplicationContext;
import io.pebbletemplates.pebble.PebbleEngine;

/**
 * A standalone Kestra {@link VariableRenderer}, no Micronaut: built like the Pebble oracle
 * ({@code Oracle.wireRenderFunctions} + {@code buildEngine}). Smoke-tested in
 * {@code ShimRunContextRenderTest}.
 */
public final class EgretVariableRenderer {
    private static VariableRenderer shared;

    private EgretVariableRenderer() {
    }

    /** One renderer per JVM (stateless with the cache off), for contexts built without one. */
    static synchronized VariableRenderer shared() {
        if (shared == null) {
            shared = build();
        }
        return shared;
    }

    public static VariableRenderer build() {
        try {
            var extension = new Extension();
            var configuration = new VariableConfiguration();
            setField(configuration, VariableConfiguration.class, "cacheEnabled", false);

            VariableRenderer[] holder = new VariableRenderer[1];
            ApplicationContext context = (ApplicationContext) Proxy.newProxyInstance(
                EgretVariableRenderer.class.getClassLoader(),
                new Class<?>[]{ApplicationContext.class},
                (proxy, method, args) -> switch (method.getName()) {
                    case "getBean" -> holder[0];
                    case "getBeansOfType" -> List.of(extension);
                    case "hashCode" -> System.identityHashCode(proxy);
                    case "equals" -> proxy == args[0];
                    case "toString" -> "egret plugin-host ApplicationContext";
                    default -> throw new UnsupportedOperationException(method.getName());
                });

            var render = new RenderFunction();
            var renderOnce = new RenderOnceFunction();
            setField(render, RenderFunction.class, "applicationContext", context);
            setField(render, RenderFunction.class, "variableConfiguration", configuration);
            // the two fields are declared on RenderFunction; RenderOnceFunction inherits them
            setField(renderOnce, RenderFunction.class, "applicationContext", context);
            setField(renderOnce, RenderFunction.class, "variableConfiguration", configuration);
            setField(extension, Extension.class, "renderFunction", render);
            setField(extension, Extension.class, "renderOnceFunction", renderOnce);
            // KI-371: the host has no secret source; a host render that calls secret() is refused
            // with its own reason and exit code rather than as a missing function.
            setField(extension, Extension.class, "secretFunction", new EgretSecretFunction());

            // Assumes the factory's single public constructor (context, configuration, meterRegistry);
            // the smoke test in ShimRunContextRenderTest catches a break at the next Kestra bump.
            var factory = (PebbleEngineFactory) PebbleEngineFactory.class
                .getConstructors()[0].newInstance(context, configuration, null);
            holder[0] = new VariableRenderer(factory, configuration);

            PebbleEngine engine = new PebbleEngine.Builder()
                .extension(extension).strictVariables(true).cacheActive(false)
                .newLineTrimming(false).autoEscaping(false).allowOverrideCoreOperators(true).build();
            holder[0].setPebbleEngine(engine);
            return holder[0];
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException("could not build the plugin-host VariableRenderer", e);
        }
    }

    private static void setField(Object target, Class<?> owner, String name, Object value)
        throws ReflectiveOperationException {
        Field f = owner.getDeclaredField(name);
        f.setAccessible(true);
        f.set(target, value);
    }
}
