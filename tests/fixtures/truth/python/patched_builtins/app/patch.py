import builtins


def quiet(*values):
    return values


builtins.print = quiet
