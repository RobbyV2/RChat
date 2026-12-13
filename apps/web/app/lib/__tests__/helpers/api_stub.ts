import type { Api } from '../../api'
import type { ArgsOf, Op, ResultOf } from '../../api/ops'

type AnyOp = Op<unknown, unknown, unknown, unknown, boolean>

// Answers the calls of one operation on `api` with `answer`; every other call goes on as before.
// A later answer for the same operation replaces this one.
export const answerOp = <O extends AnyOp>(
  api: Pick<Api, 'call'>,
  op: O,
  answer: (args: ArgsOf<O>) => ResultOf<O> | Promise<ResultOf<O>>
) => {
  const before = api.call
  api.call = ((asked: AnyOp, args: unknown) => {
    if (asked !== op) return before.call(api, asked as never, args as never)
    try {
      return Promise.resolve(answer(args as ArgsOf<O>))
    } catch (error) {
      return Promise.reject(error)
    }
  }) as Api['call']
}
