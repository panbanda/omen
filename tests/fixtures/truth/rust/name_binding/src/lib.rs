pub struct Stack<T>(pub T);

impl<T> Stack<T> {
    pub fn empty() -> usize {
        0
    }
}

pub trait Tracked {
    fn track(&self) -> usize {
        2
    }
}

impl<T> Tracked for Stack<T> {}

pub fn helper() -> usize {
    3
}

pub fn generic<T>() -> usize {
    4
}

pub fn shadowed(pair: (fn() -> usize, usize)) -> usize {
    let (helper, _) = pair;
    helper()
}

pub fn default_method(stack: Stack<u8>) -> usize {
    stack.track()
}

pub fn through_trait(stack: Stack<u8>) -> usize {
    <Stack<u8> as Tracked>::track(&stack)
}

pub fn type_arguments() -> usize {
    generic::<u8>()
}

pub fn type_arguments_in_path() -> usize {
    Stack::<u8>::empty()
}

pub mod inner {
    pub fn helper() -> usize {
        5
    }

    pub fn outer() -> usize {
        super::helper()
    }

    pub mod deep {
        pub fn above() -> usize {
            super::helper()
        }
    }
}
