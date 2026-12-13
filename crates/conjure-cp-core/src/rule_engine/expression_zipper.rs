#![allow(dead_code)]
use std::sync::Arc;

use uniplate::zipper::Zipper;

use crate::ast::Expression;

/// Traverses expressions in a root expression tree, but not into comprehensions.
///
/// TODO: Explore whether the rewriter should traverse into comprehensions.
///
/// Same types and usage as `Biplate::contexts_bi`.
pub(super) fn expression_ctx(
    root_expression: Expression,
) -> impl Iterator<Item = (Expression, Arc<dyn Fn(Expression) -> Expression>)> {
    ExpressionCtx {
        zipper: ExpressionZipper {
            inner: Zipper::new(root_expression),
        },
        catch_parents: Vec::new(),
        done: false,
    }
}

/// A zipper that traverses over an expression tree and does not traverse into comprehensions.
#[derive(Clone)]
#[doc(hidden)]
pub struct ExpressionZipper {
    inner: Zipper<Expression>,
}

impl ExpressionZipper {
    #[doc(hidden)]
    pub fn go_left(&mut self) -> Option<()> {
        self.inner.go_left()
    }

    #[doc(hidden)]
    pub fn go_right(&mut self) -> Option<()> {
        self.inner.go_right()
    }

    #[doc(hidden)]
    pub fn go_up(&mut self) -> Option<()> {
        self.inner.go_up()
    }

    #[doc(hidden)]
    pub fn rebuild_root(self) -> Expression {
        self.inner.rebuild_root()
    }

    #[doc(hidden)]
    pub fn go_down(&mut self) -> Option<()> {
        // Do not enter comprehensions.
        if matches!(self.inner.focus(), Expression::Comprehension(_, _)) {
            None
        } else {
            self.inner.go_down()
        }
    }

    #[doc(hidden)]
    pub fn focus(&self) -> &Expression {
        self.inner.focus()
    }

    #[doc(hidden)]
    pub fn replace_focus(&mut self, new_focus: Expression) -> Expression {
        self.inner.replace_focus(new_focus)
    }

    #[doc(hidden)]
    pub fn focus_mut(&mut self) -> &mut Expression {
        self.inner.focus_mut()
    }

    #[doc(hidden)]
    pub fn new(root_expression: Expression) -> Self {
        ExpressionZipper {
            inner: Zipper::new(root_expression),
        }
    }
}

pub struct ExpressionCtx {
    zipper: ExpressionZipper,
    catch_parents: Vec<bool>,
    done: bool,
}

impl ExpressionCtx {
    /// Track the enclosing operators as the zipper descends and returns to siblings.
    fn advance(&mut self) {
        let catches = matches!(self.zipper.focus(), Expression::CatchUndef(..));
        if self.zipper.go_down().is_some() {
            self.catch_parents.push(catches);
            return;
        }
        while self.zipper.go_right().is_none() {
            if self.zipper.go_up().is_none() {
                self.done = true;
                return;
            }
            self.catch_parents.pop();
        }
    }
}

impl Iterator for ExpressionCtx {
    type Item = (Expression, Arc<dyn Fn(Expression) -> Expression>);

    fn next(&mut self) -> Option<Self::Item> {
        // As in the arena traversal, leave the guard for catchUndef and visit its operands.
        while !self.done
            && self.catch_parents.last() == Some(&true)
            && matches!(self.zipper.focus(), Expression::Bubble(..))
        {
            self.advance();
        }
        if self.done {
            return None;
        }
        let node = self.zipper.focus().clone();
        let zipper = self.zipper.clone();

        #[allow(clippy::arc_with_non_send_sync)]
        let ctx = Arc::new(move |x| {
            let mut zipper2 = zipper.clone();
            *zipper2.focus_mut() = x;
            zipper2.rebuild_root()
        });
        self.advance();
        Some((node, ctx))
    }
}
