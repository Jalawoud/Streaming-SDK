package org.streaming.portable.sdk;

import java.util.EnumSet;
import java.util.Set;

/** Installed entry points. Each operation still needs host authorization. */
public enum Capability {
    PREPARE("prepare", StreamInfo.class, Services.class),
    EVENT("event", StreamInfo.class, Phase.class, Services.class),
    INVOKE("invoke", Request.class),
    OBSERVE("observe", StreamInfo.class, Media.class);

    private final String method;
    private final Class<?>[] parameters;

    Capability(String method, Class<?>... parameters) {
        this.method = method;
        this.parameters = parameters;
    }

    static Set<Capability> implementedBy(Plugin plugin) {
        EnumSet<Capability> implemented = EnumSet.noneOf(Capability.class);
        try {
            for (Capability c : values()) {
                if (plugin.getClass().getMethod(c.method, c.parameters).getDeclaringClass() != Plugin.class) {
                    implemented.add(c);
                }
            }
        } catch (NoSuchMethodException ex) {
            throw new IllegalStateException("Plugin callback methods are unavailable", ex);
        }
        return implemented;
    }
}
