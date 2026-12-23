package android.content;

import android.net.Uri;
import android.os.Bundle;
import java.util.LinkedHashSet;
import java.util.Set;

public class Intent {
    public static final int FLAG_GRANT_READ_URI_PERMISSION = 0x1;
    public static final int FLAG_GRANT_WRITE_URI_PERMISSION = 0x2;
    public static final int FLAG_GRANT_PERSISTABLE_URI_PERMISSION = 0x40;
    public static final int FLAG_GRANT_PREFIX_URI_PERMISSION = 0x80;
    public static final int FLAG_ACTIVITY_NEW_TASK = 0x10000000;
    public static final int FLAG_ACTIVITY_CLEAR_TOP = 0x04000000;
    public static final int FLAG_ACTIVITY_SINGLE_TOP = 0x20000000;

    private String action;
    private Uri data;
    private int flags;
    private ComponentName component;
    private Set<String> categories;

    public Intent(String action, String uri) {
        this.action = action;
        this.data = uri == null ? null : new Uri(uri);
    }
    public Intent(Intent other) {
        action = other.action;
        data = other.data;
        flags = other.flags;
        component = other.component;
        categories = other.categories == null ? null : new LinkedHashSet<>(other.categories);
    }
    public String getAction() { return action; }
    public Uri getData() { return data; }
    public String getType() { return null; }
    public int getFlags() { return flags; }
    public Intent setFlags(int value) { flags = value; return this; }
    public Set<String> getCategories() { return categories; }
    public Intent addCategory(String value) {
        if (categories == null) categories = new LinkedHashSet<>();
        categories.add(value);
        return this;
    }
    public void removeCategory(String value) {
        categories.remove(value);
        if (categories.isEmpty()) categories = null;
    }
    public Intent setComponent(ComponentName value) { component = value; return this; }
    public ComponentName getComponent() { return component; }
    public void setSelector(Intent value) {}
    public Bundle getExtras() { return null; }
}
