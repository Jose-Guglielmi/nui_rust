package android.os;

import java.util.HashMap;
import java.util.Map;
import java.util.Set;

public class Bundle {
    private final Map<String, Object> map = new HashMap<>();
    public void putLong(String key, long value) { map.put(key, value); }
    public long getLong(String key, long fallback) {
        Object value = map.get(key);
        return value == null ? fallback : (Long) value;
    }
    public Set<String> keySet() { return map.keySet(); }
    public Object get(String key) { return map.get(key); }
    public void setClassLoader(ClassLoader loader) {}
}
