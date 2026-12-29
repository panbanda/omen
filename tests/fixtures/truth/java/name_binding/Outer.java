import java.util.List;

class Outer {
    static int help() {
        return 1;
    }

    int both() {
        return 2;
    }

    int one(int first) {
        return first;
    }

    int one(int first, int second) {
        return second;
    }

    class Inner {
        int both() {
            return 3;
        }

        int callsOuter() {
            return help();
        }

        int callsInner() {
            return both();
        }

        int namesOuter() {
            return Outer.this.both();
        }
    }

    int comment(int value) {
        return one(value /* the first */);
    }

    int cast(Object value) {
        return ((Outer) value).both();
    }

    int pattern(Object value) {
        if (value instanceof Outer other) {
            return other.both();
        }
        return 0;
    }

    int rest(int... values) {
        return values.length;
    }

    int callsRest() {
        return rest(1, 2, 3);
    }
}

enum Color {
    RED(1),
    NONE;

    Color() {
    }

    Color(int code) {
    }
}
