namespace Site;

partial class Page
{
    int Run()
    {
        return Helper();
    }

    int TypeArguments()
    {
        return Generic<int>();
    }

    int OutName()
    {
        Make(out Page page);
        return page.Helper();
    }

    int Conditional(Page page)
    {
        return page?.Helper() ?? 0;
    }

    int Optional()
    {
        return Log("a");
    }

    class Nested
    {
        int CallsOuter()
        {
            return Shared();
        }
    }
}
