namespace Site
{
    partial class Page
    {
        int Helper()
        {
            return 1;
        }

        static int Shared()
        {
            return 2;
        }

        int Generic<T>()
        {
            return 3;
        }

        void Make(out Page page)
        {
            page = this;
        }

        int Log(string text, bool force = false)
        {
            return 4;
        }
    }
}
