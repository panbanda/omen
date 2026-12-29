from contextlib import contextmanager


class Session:
    def __enter__(self):
        return self

    def __exit__(self, *error):
        return False

    def save(self):
        return 1


def helper():
    return 2


def with_statement():
    with Session() as session:
        return session.save()


def loop_name(values):
    for helper in values:
        return helper()


def tuple_name(pair):
    helper, _ = pair
    return helper()


def match_name(value):
    match value:
        case [helper]:
            return helper()


def part_of_value(flag):
    session = Session() if flag else open("file")
    return session.save()


def local_import():
    from other import helper

    return helper()


def after_local_import():
    return helper()
