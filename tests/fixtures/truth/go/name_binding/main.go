package main

type Service struct{}

func (s *Service) Start() int { return 1 }

type Host struct {
	first, second *Service
}

func helper() int { return 2 }

func generic[T any]() int { return 3 }

func secondField(host Host) int {
	return host.second.Start()
}

func typeArguments() int {
	return generic[int]()
}

func rangeName(values []func() int) int {
	for _, helper := range values {
		return helper()
	}
	return 0
}

func functionList(values []func() int) int {
	return values[0]()
}

func typeSwitch(value any) int {
	switch service := value.(type) {
	case *Service:
		return service.Start()
	}
	return helper()
}

func assertion(value any) int {
	return value.(*Service).Start()
}

func main() {
	secondField(Host{})
}
